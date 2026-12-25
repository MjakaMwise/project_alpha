// Orders: tracked by the customer, handled and marked as paid by the shop that sells them.
use crate::{
    ApiError, App, Shopper,
    auth::{Staff, db_error, require_staff},
    checkout::{PAYMENT_COLUMNS, Payments},
    database::{Bind, Connection, Param, Transaction, params},
    error,
    limits::Origin,
    store,
    visitor::Visitor,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

pub const STATUSES: [&str; 6] = ["placed", "confirmed", "preparing", "out_for_delivery", "delivered", "cancelled"];
const PAYMENT_STATUSES: [&str; 5] = ["unpaid", "submitted", "paid", "refund_due", "refunded"];
/// Orders on one page of the shop's list.
const PAGE: usize = 100;

/// The one status an order moves to next. Delivered and cancelled are final.
fn next_status(status: &str) -> Option<&'static str> {
    match status {
        "placed" => Some("confirmed"),
        "confirmed" => Some("preparing"),
        "preparing" => Some("out_for_delivery"),
        "out_for_delivery" => Some("delivered"),
        _ => None,
    }
}

/// Where the shop may move a payment. A customer only ever hands in a code: unpaid to submitted.
/// Money that comes in for a cancelled order has to go back.
fn next_payments(order: &str, payment: &str) -> &'static [&'static str] {
    match (order, payment) {
        ("cancelled", "unpaid" | "refunded") => &["refund_due"],
        ("cancelled", "refund_due") => &["refunded", "unpaid"],
        ("cancelled", _) => &[],
        (_, "unpaid") => &["paid"],
        (_, "submitted") => &["paid", "unpaid"],
        (_, "paid") => &["unpaid"],
        _ => &[],
    }
}

pub fn number(id: i64) -> String {
    format!("CU-{id:06}")
}

fn parse_number(text: &str) -> Option<i64> {
    let text = text.trim().to_ascii_uppercase();
    let digits = text.strip_prefix("CU-").or_else(|| text.strip_prefix("CU")).unwrap_or(&text);
    digits.trim().parse().ok().filter(|id| *id > 0)
}

/// Last nine digits, so 0712 345 678, +254712345678 and 712345678 all match.
fn phone_key(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    digits[digits.len().saturating_sub(9)..].to_string()
}

fn bad(message: &str) -> ApiError {
    error(StatusCode::BAD_REQUEST, message)
}

fn no_order() -> ApiError {
    error(StatusCode::NOT_FOUND, "Order not found.")
}

fn just_changed() -> ApiError {
    error(StatusCode::CONFLICT, "This order has just changed. Open it again to see where it is now.")
}

#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct Delivery {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub note: String,
}

impl Delivery {
    /// Trims and checks checkout details. Name, phone and address are required.
    pub fn validated(&self) -> Result<Delivery, ApiError> {
        let name = self.name.trim().to_string();
        let phone = self.phone.trim().to_string();
        let address = self.address.trim().to_string();
        let note = self.note.trim().to_string();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(bad("Enter the name for the delivery (up to 80 characters)."));
        }
        let digits = phone.chars().filter(char::is_ascii_digit).count();
        if !(9..=15).contains(&digits) || !phone.chars().all(|c| c.is_ascii_digit() || " +-()".contains(c)) {
            return Err(bad("Enter a phone number, for example 0712 345 678."));
        }
        if address.is_empty() || address.chars().count() > 200 {
            return Err(bad("Enter the delivery address or area (up to 200 characters)."));
        }
        if note.chars().count() > 300 {
            return Err(bad("Keep the note under 300 characters."));
        }
        Ok(Delivery { name, phone, address, note })
    }
}

/* ---------- the history of an order ---------- */

/// Adds a line to the history. `kind` is "status" or "payment".
pub fn log(conn: &Connection, id: i64, kind: &str, status: &str, note: &str, actor: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO order_events (order_id, kind, status, note, actor, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, kind, status, note, actor, store::now()],
    )?;
    Ok(())
}

/// One-time move of demo orders that only lived inside shopper activity records.
pub fn migrate_demo_orders(conn: &mut Connection) -> Result<(), Box<dyn std::error::Error>> {
    if store::meta(conn, "orders_migrated")? {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let shoppers: Vec<(String, String)> = {
        let mut statement = tx.prepare("SELECT id, data FROM shoppers")?;
        let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut moved = 0;
    for (key, data) in shoppers {
        let Ok(shopper) = serde_json::from_str::<Shopper>(&data) else { continue };
        let user_id = key.strip_prefix("user-").and_then(|id| id.parse().ok()).filter(|id| crate::user_key(*id) == key);
        for order in &shopper.orders {
            moved += move_demo_order(&tx, &key, user_id, order)?;
        }
    }
    tx.execute_batch(store::SHOP_OF_EARLIER_ORDERS)?;
    tx.execute("INSERT INTO meta (key, value) VALUES ('orders_migrated', '1')", [])?;
    tx.commit()?;
    if moved > 0 {
        println!("Moved {moved} demo orders into order tracking.");
    }
    Ok(())
}

fn move_demo_order(conn: &Connection, shopper_key: &str, user_id: Option<i64>, order: &crate::Order) -> rusqlite::Result<usize> {
    let moved = conn.execute(
        "INSERT OR IGNORE INTO orders (ref, checkout, shopper_key, user_id, total, status, created_at, updated_at)
         VALUES (?1, ?1, ?2, ?3, ?4, 'placed', ?5, ?5)",
        params![order.id, shopper_key, user_id, order.amount, store::now()],
    )?;
    if moved == 0 {
        return Ok(0);
    }
    let id = conn.last_insert_rowid();
    // Cart orders list their products, older ones have a single one.
    let single = [crate::OrderItem { product_id: order.product_id.clone(), quantity: 1 }];
    for line in if order.items.is_empty() { &single[..] } else { &order.items[..] } {
        let sold = conn.execute(
            "INSERT INTO order_items (order_id, product_id, name, shop_id, shop_name, price, quantity, image)
             SELECT ?1, p.id, p.name, s.id, s.name, p.price, ?2, p.image FROM products p JOIN shops s ON s.id = p.shop_id WHERE p.id = ?3",
            params![id, line.quantity, line.product_id],
        )?;
        if sold == 0 {
            conn.execute(
                "INSERT INTO order_items (order_id, product_id, name, price, quantity) VALUES (?1, ?2, ?2, 0, ?3)",
                params![id, line.product_id, line.quantity],
            )?;
        }
    }
    log(conn, id, "status", "placed", "Demo order placed before tracking existed", "customer")?;
    Ok(1)
}

/* ---------- reading ---------- */

/// Who reads an order. Customers do not see the names of the people working in the shop.
#[derive(Clone, Copy, PartialEq)]
pub enum Reader {
    Customer,
    Staff,
}

/// The orders with these ids, in the same sequence.
pub fn read(conn: &Connection, ids: &[i64], reader: Reader) -> Result<Vec<Value>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let marks = (1..=ids.len()).map(|n| format!("?{n}")).collect::<Vec<_>>().join(", ");
    let values = || ids.iter().map(Bind::param).collect::<Vec<Param>>();
    let mut items: HashMap<i64, Vec<Value>> = HashMap::new();
    let mut events: HashMap<(i64, bool), Vec<Value>> = HashMap::new();
    conn.prepare(&format!("SELECT * FROM order_items WHERE order_id IN ({marks}) ORDER BY rowid"))
        .and_then(|mut statement| {
            for row in statement.query_map(values(), |r| {
                Ok((r.get::<_, i64>("order_id")?, json!({
                    "product_id": r.get::<_, String>("product_id")?,
                    "name": r.get::<_, String>("name")?,
                    "shop_id": r.get::<_, Option<i64>>("shop_id")?,
                    "shop_name": r.get::<_, String>("shop_name")?,
                    "price": r.get::<_, i64>("price")?,
                    "quantity": r.get::<_, i64>("quantity")?,
                    "image": r.get::<_, Option<String>>("image")?,
                })))
            })? {
                let (order, item) = row?;
                items.entry(order).or_default().push(item);
            }
            Ok(())
        })
        .map_err(db_error)?;
    conn.prepare(&format!("SELECT * FROM order_events WHERE order_id IN ({marks}) ORDER BY at, rowid"))
        .and_then(|mut statement| {
            for row in statement.query_map(values(), |r| {
                let actor: String = r.get("actor")?;
                let actor = match reader {
                    Reader::Customer if actor != "customer" => "shop".into(),
                    _ => actor,
                };
                let payment = r.get::<_, String>("kind")? == "payment";
                Ok(((r.get::<_, i64>("order_id")?, payment), json!({
                    "status": r.get::<_, String>("status")?,
                    "note": r.get::<_, String>("note")?,
                    "actor": actor,
                    "at": r.get::<_, i64>("at")?,
                })))
            })? {
                let (key, event) = row?;
                events.entry(key).or_default().push(event);
            }
            Ok(())
        })
        .map_err(db_error)?;
    let mut orders: HashMap<i64, Value> = conn
        .prepare(&format!(
            "SELECT o.*, s.name AS shop_name, {PAYMENT_COLUMNS} FROM orders o LEFT JOIN shops s ON s.id = o.shop_id WHERE o.id IN ({marks})"
        ))
        .and_then(|mut statement| {
            statement
                .query_map(values(), |r| {
                    let id: i64 = r.get("id")?;
                    let status: String = r.get("status")?;
                    let shop_id: Option<i64> = r.get("shop_id")?;
                    let method: String = r.get("payment_method")?;
                    let payment_status: String = r.get("payment_status")?;
                    let total: i64 = r.get("total")?;
                    let delivery_fee: Option<i64> = r.get("delivery_fee")?;
                    // Where to pay, for as long as there is something to pay.
                    let mpesa = match (shop_id, method.as_str(), payment_status.as_str()) {
                        (Some(_), "mpesa", "unpaid" | "submitted") if status != "cancelled" => Payments::from_row(r)?.mpesa_json().map(|mut mpesa| {
                            if mpesa["kind"] == "paybill" && mpesa["account"] == "" {
                                mpesa["account"] = json!(number(id));
                            }
                            mpesa
                        }),
                        _ => None,
                    };
                    let mut order = json!({
                        "id": id,
                        "number": number(id),
                        "checkout": r.get::<_, String>("checkout")?,
                        "shop": shop_id.map(|id| Ok::<_, rusqlite::Error>(json!({ "id": id, "name": r.get::<_, String>("shop_name")? }))).transpose()?,
                        "status": status,
                        "next_status": next_status(&status),
                        "goods": total - delivery_fee.unwrap_or(0),
                        "delivery_fee": delivery_fee,
                        "total": total,
                        "created_at": r.get::<_, i64>("created_at")?,
                        "updated_at": r.get::<_, i64>("updated_at")?,
                        "customer": {
                            "name": r.get::<_, String>("customer_name")?,
                            "phone": r.get::<_, String>("phone")?,
                            "address": r.get::<_, String>("address")?,
                            "note": r.get::<_, String>("note")?,
                        },
                        "payment": {
                            "method": method,
                            "status": payment_status,
                            "code": r.get::<_, String>("mpesa_code")?,
                            "mpesa": mpesa,
                            "events": events.remove(&(id, true)).unwrap_or_default(),
                        },
                        "items": items.remove(&id).unwrap_or_default(),
                        "events": events.remove(&(id, false)).unwrap_or_default(),
                        "account": r.get::<_, Option<i64>>("user_id")?.is_some(),
                    });
                    if reader == Reader::Staff {
                        order["payment"]["next"] = json!(next_payments(&status, &payment_status));
                    }
                    Ok((id, order))
                })?
                .collect()
        })
        .map_err(db_error)?;
    Ok(ids.iter().filter_map(|id| orders.remove(id)).collect())
}

fn read_one(conn: &Connection, id: i64, reader: Reader) -> Result<Json<Value>, ApiError> {
    read(conn, &[id], reader)?.pop().map(Json).ok_or_else(no_order)
}

/* ---------- changing ---------- */

/// Moves an order on, once: two people who press at the same moment do not both succeed.
/// Cancelling puts the products back and asks for a refund when money may have arrived.
fn change_status(tx: &Transaction, id: i64, from: &str, to: &str, note: &str, actor: &str) -> Result<(), ApiError> {
    let changed = tx
        .execute("UPDATE orders SET status = ?1, updated_at = ?2 WHERE id = ?3 AND status = ?4", params![to, store::now(), id, from])
        .map_err(db_error)?;
    if changed == 0 {
        return Err(just_changed());
    }
    log(tx, id, "status", to, note, actor).map_err(db_error)?;
    if to != "cancelled" {
        return Ok(());
    }
    put_back(tx, id).map_err(db_error)?;
    let owed = tx
        .execute("UPDATE orders SET payment_status = 'refund_due' WHERE id = ?1 AND payment_status IN ('submitted', 'paid')", [id])
        .map_err(db_error)?;
    if owed > 0 {
        log(tx, id, "payment", "refund_due", "The order was cancelled", actor).map_err(db_error)?;
    }
    Ok(())
}

/// Returns what the order took from the stock. Same sequence as taking it.
fn put_back(tx: &Transaction, id: i64) -> rusqlite::Result<()> {
    let taken: Vec<(String, i64)> = tx
        .prepare("SELECT product_id, stock_taken FROM order_items WHERE order_id = ?1 AND stock_taken > 0")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut taken = taken;
    taken.sort();
    for (product, quantity) in taken {
        tx.execute("UPDATE products SET stock = stock + ?1 WHERE id = ?2 AND stock IS NOT NULL", params![quantity, product])?;
    }
    tx.execute("UPDATE order_items SET stock_taken = 0 WHERE order_id = ?1", [id])?;
    Ok(())
}

fn note(text: &str) -> Result<&str, ApiError> {
    let text = text.trim();
    if text.chars().count() > 300 {
        return Err(bad("Keep the note under 300 characters."));
    }
    Ok(text)
}

/// An M-Pesa code as it stands in the message: ten letters and digits.
fn mpesa_code(text: &str) -> Result<String, ApiError> {
    let code: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    if code.len() != 10 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(bad("Enter the 10 letters and digits from the start of the M-Pesa message, for example SLP4K7XQ2M."));
    }
    Ok(code)
}

/// Turns the unique code of a payment into words.
fn code_taken(result: rusqlite::Result<usize>) -> Result<usize, ApiError> {
    match result {
        Err(rusqlite::Error::SqliteFailure(failure, _)) if failure.code == rusqlite::ErrorCode::ConstraintViolation => {
            Err(error(StatusCode::CONFLICT, "This M-Pesa code already belongs to another order. Check the message again."))
        }
        other => other.map_err(db_error),
    }
}

/* ---------- customer ---------- */

pub async fn mine(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, ApiError> {
    let conn = app.conn()?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM orders WHERE shopper_key = ?1 OR (?2 IS NOT NULL AND user_id = ?2) ORDER BY id DESC LIMIT 100")
        .and_then(|mut s| s.query_map(params![visitor.key, visitor.user_id()], |r| r.get(0))?.collect())
        .map_err(db_error)?;
    let orders = read(&conn, &ids, Reader::Customer)?;
    Ok(visitor.answer(json!({ "orders": orders })))
}

#[derive(Deserialize)]
pub struct Lookup {
    number: String,
    phone: String,
}

/// Finds an order by its number and the phone used at checkout. Guessing is limited.
fn find_by_phone(app: &App, conn: &Connection, origin: &Origin, id: i64, phone: &str) -> Result<(), ApiError> {
    let mut rules = vec![(format!("lookup {id}"), 5)];
    rules.extend(origin.rule("lookup", 30));
    app.limits.attempt(&rules)?;
    let used: Option<String> = conn
        .query_row("SELECT phone FROM orders WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .map_err(db_error)?;
    let wanted = phone_key(phone);
    if wanted.len() != 9 || used.is_none_or(|used| phone_key(&used) != wanted) {
        return Err(error(StatusCode::NOT_FOUND, "No order matches that number and phone."));
    }
    app.limits.give_back(&rules);
    app.limits.forget(&rules[0].0);
    Ok(())
}

/// Guests track an order with its number and the phone used at checkout.
pub async fn lookup(State(app): State<Arc<App>>, origin: Origin, Json(body): Json<Lookup>) -> Result<Json<Value>, ApiError> {
    let id = parse_number(&body.number).ok_or_else(|| error(StatusCode::NOT_FOUND, "No order matches that number and phone."))?;
    let conn = app.conn()?;
    find_by_phone(&app, &conn, &origin, id, &body.phone)?;
    read_one(&conn, id, Reader::Customer)
}

/// The id of an order that belongs to this visitor.
fn own_order(conn: &Connection, visitor: &Visitor, order: &str) -> Result<i64, ApiError> {
    let id = parse_number(order).ok_or_else(no_order)?;
    conn.query_row(
        "SELECT id FROM orders WHERE id = ?1 AND (shopper_key = ?2 OR (?3 IS NOT NULL AND user_id = ?3))",
        params![id, visitor.key, visitor.user_id()],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_error)?
    .ok_or_else(no_order)
}

/// Customers cancel their own order for as long as the shop has not started on it.
pub async fn cancel(State(app): State<Arc<App>>, headers: HeaderMap, Path(order): Path<String>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    let id = own_order(&conn, &visitor, &order)?;
    let status: String = conn.query_row("SELECT status FROM orders WHERE id = ?1", [id], |r| r.get(0)).map_err(db_error)?;
    if status == "cancelled" {
        return Err(error(StatusCode::CONFLICT, "This order is already cancelled."));
    }
    if status != "placed" {
        return Err(error(StatusCode::CONFLICT, "This order is already being prepared, so it can no longer be cancelled here."));
    }
    change_status(&conn, id, "placed", "cancelled", "Cancelled by the customer", "customer")?;
    conn.commit().map_err(db_error)?;
    read_one(&db, id, Reader::Customer)
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
    /// For someone who found the order by number and phone.
    #[serde(default)]
    phone: Option<String>,
}

/// The customer hands in the code of an M-Pesa payment. That is a claim; only the shop, which sees
/// the money, marks the order as paid.
pub async fn submit_code(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    origin: Origin,
    Path(order): Path<String>,
    Json(body): Json<Code>,
) -> Result<Json<Value>, ApiError> {
    let code = mpesa_code(&body.code)?;
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    let id = match (own_order(&conn, &visitor, &order), &body.phone) {
        (Err((StatusCode::NOT_FOUND, _)), Some(phone)) => {
            let id = parse_number(&order).ok_or_else(no_order)?;
            find_by_phone(&app, &conn, &origin, id, phone)?;
            id
        }
        (found, _) => found?,
    };
    app.limits.attempt(&[(format!("code for {id}"), 10)])?;
    let changed = code_taken(conn.execute(
        "UPDATE orders SET payment_status = 'submitted', mpesa_code = ?1, updated_at = ?2
         WHERE id = ?3 AND payment_method = 'mpesa' AND payment_status IN ('unpaid', 'submitted') AND status <> 'cancelled'",
        params![code, store::now(), id],
    ))?;
    if changed == 0 {
        return Err(error(StatusCode::CONFLICT, "This order does not wait for an M-Pesa payment."));
    }
    log(&conn, id, "payment", "submitted", &code, "customer").map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    read_one(&db, id, Reader::Customer)
}

/* ---------- shop owners and admins ---------- */

/// An order of a shop this person works for. Everything else does not exist for them.
fn shop_order(conn: &Connection, staff: &Staff, id: i64) -> Result<(String, String), ApiError> {
    conn.query_row(
        "SELECT status, payment_status FROM orders WHERE id = ?1
         AND (?2 IS NULL OR shop_id IN (SELECT id FROM shops WHERE owner_id = ?2))",
        params![id, staff.only()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(db_error)?
    .ok_or_else(no_order)
}

pub async fn admin_list(State(app): State<Arc<App>>, headers: HeaderMap, Query(query): Query<HashMap<String, String>>) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let staff = require_staff(&conn, &headers)?;
    let get = |name: &str| query.get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let whole = |name: &str| get(name).and_then(|s| s.parse::<i64>().ok());
    let status = get("status").filter(|s| STATUSES.contains(&s.as_str()) || s == "active");
    let payment = get("payment").filter(|s| PAYMENT_STATUSES.contains(&s.as_str()));
    let q = get("q").unwrap_or_default();
    let pattern = format!("%{}%", q.replace(['%', '_'], ""));
    let mut ids: Vec<i64> = conn
        .prepare(&format!(
            "SELECT o.id FROM orders o
             WHERE (?1 IS NULL OR o.status = ?1 OR (?1 = 'active' AND o.status IN ('confirmed', 'preparing', 'out_for_delivery')))
               AND (?2 IS NULL OR o.shop_id = ?2 OR (o.shop_id IS NULL AND EXISTS (SELECT 1 FROM order_items i WHERE i.order_id = o.id AND i.shop_id = ?2)))
               AND (?3 IS NULL OR o.created_at >= ?3)
               AND (?4 IS NULL OR o.created_at < ?4)
               AND (?5 = '' OR o.id = ?6 OR o.customer_name LIKE ?7 OR o.address LIKE ?7 OR (o.mpesa_code <> '' AND o.mpesa_code LIKE ?7)
                    OR (length(?8) >= 4 AND replace(replace(replace(o.phone, ' ', ''), '-', ''), '+', '') LIKE '%' || ?8 || '%'))
               AND (?9 IS NULL OR o.shop_id IN (SELECT id FROM shops WHERE owner_id = ?9))
               AND (?10 IS NULL OR o.payment_status = ?10)
               AND (?11 IS NULL OR o.id < ?11)
             ORDER BY o.id DESC LIMIT {}",
            PAGE + 1
        ))
        .and_then(|mut s| {
            s.query_map(
                params![status, whole("shop"), whole("from"), whole("to"), q, parse_number(&q), pattern, phone_key(&q), staff.only(), payment, whole("before")],
                |r| r.get(0),
            )?
            .collect()
        })
        .map_err(db_error)?;
    let more = ids.len() > PAGE;
    ids.truncate(PAGE);
    // "Today" starts at the time the page sends (local midnight); default: last 24 hours.
    let today = whole("today").unwrap_or(store::now() - 86_400);
    let counts = conn
        .query_row(
            "SELECT COUNT(*) AS total,
                    COUNT(CASE WHEN status = 'placed' THEN 1 END) AS new,
                    COUNT(CASE WHEN status IN ('confirmed', 'preparing', 'out_for_delivery') THEN 1 END) AS in_progress,
                    COUNT(CASE WHEN status = 'delivered' AND updated_at >= ?1 THEN 1 END) AS delivered_today,
                    COUNT(CASE WHEN payment_status = 'submitted' THEN 1 END) AS payments_to_check,
                    COUNT(CASE WHEN payment_status = 'refund_due' THEN 1 END) AS refunds_due
             FROM orders WHERE (?2 IS NULL OR shop_id IN (SELECT id FROM shops WHERE owner_id = ?2))",
            params![today, staff.only()],
            |r| {
                Ok(json!({
                    "total": r.get::<_, i64>("total")?,
                    "new": r.get::<_, i64>("new")?,
                    "in_progress": r.get::<_, i64>("in_progress")?,
                    "delivered_today": r.get::<_, i64>("delivered_today")?,
                    "payments_to_check": r.get::<_, i64>("payments_to_check")?,
                    "refunds_due": r.get::<_, i64>("refunds_due")?,
                }))
            },
        )
        .map_err(db_error)?;
    Ok(Json(json!({ "orders": read(&conn, &ids, Reader::Staff)?, "more": more, "counts": counts })))
}

pub async fn admin_get(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let staff = require_staff(&conn, &headers)?;
    shop_order(&conn, &staff, id)?;
    read_one(&conn, id, Reader::Staff)
}

#[derive(Deserialize)]
pub struct StatusInput {
    status: String,
    #[serde(default)]
    note: String,
}

pub async fn admin_update(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<StatusInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_staff(&conn, &headers)?;
    let (current, _) = shop_order(&conn, &staff, id)?;
    let note = note(&input.note)?;
    let allowed = Some(input.status.as_str()) == next_status(&current)
        || (input.status == "cancelled" && !matches!(current.as_str(), "delivered" | "cancelled"));
    if !allowed {
        return Err(error(StatusCode::CONFLICT, "That status change is not possible from the order's current status."));
    }
    change_status(&conn, id, &current, &input.status, note, &staff.actor())?;
    conn.commit().map_err(db_error)?;
    read_one(&db, id, Reader::Staff)
}

#[derive(Deserialize)]
pub struct PaymentInput {
    status: String,
    #[serde(default)]
    note: String,
    /// The M-Pesa code the shop sees on its own phone or statement, when it knows one.
    #[serde(default)]
    code: Option<String>,
}

/// The shop says what happened to the money.
pub async fn admin_payment(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<PaymentInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_staff(&conn, &headers)?;
    let (order, current) = shop_order(&conn, &staff, id)?;
    let note = note(&input.note)?;
    if !next_payments(&order, &current).contains(&input.status.as_str()) {
        return Err(error(StatusCode::CONFLICT, "That is not possible from the payment's current state."));
    }
    let code = match input.code.as_deref().map(str::trim).filter(|code| !code.is_empty()) {
        Some(code) if input.status == "paid" || input.status == "refund_due" => Some(mpesa_code(code)?),
        _ => None,
    };
    // A code that turned out to be wrong makes room for the right one. It stays in the history.
    let forget = input.status == "unpaid";
    let changed = code_taken(conn.execute(
        "UPDATE orders SET payment_status = ?1, updated_at = ?2,
                mpesa_code = CASE WHEN ?3 = 1 THEN '' ELSE COALESCE(?4, mpesa_code) END
         WHERE id = ?5 AND payment_status = ?6 AND status = ?7",
        params![input.status, store::now(), i64::from(forget), code, id, current, order],
    ))?;
    if changed == 0 {
        return Err(just_changed());
    }
    let note = [code.as_deref().unwrap_or(""), note].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    log(&conn, id, "payment", &input.status, &note, &staff.actor()).map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    read_one(&db, id, Reader::Staff)
}
