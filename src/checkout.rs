// From cart to orders. The browser says what it wants and how many; names, prices, stock and totals
// always come from the product table. A cart with products of several shops becomes one order for
// each shop, because every shop is paid and delivers by itself.
use crate::{
    ApiError, App, OrderItem,
    auth::db_error,
    database::{Connection, Row, Transaction, params},
    error,
    orders::{self, Delivery},
    store,
    visitor::Visitor,
};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

const MOST_OF_ONE: u32 = 99;
const MOST_PRODUCTS: usize = 50;

/// How a shop is paid. The customer sees these on the checkout page and on the order.
pub struct Payments {
    /// '', 'till' or 'paybill'.
    pub mpesa_kind: String,
    pub mpesa_number: String,
    /// The account number for a paybill; empty means the number of the order.
    pub mpesa_account: String,
    /// The name M-Pesa shows for this number, so the customer can check it.
    pub mpesa_name: String,
    pub on_delivery: bool,
    /// None: the shop agrees the delivery cost with the customer.
    pub delivery_fee: Option<i64>,
}

impl Payments {
    pub fn from_row(row: &Row) -> rusqlite::Result<Payments> {
        Ok(Payments {
            mpesa_kind: row.get("mpesa_kind")?,
            mpesa_number: row.get("mpesa_number")?,
            mpesa_account: row.get("mpesa_account")?,
            mpesa_name: row.get("mpesa_name")?,
            on_delivery: row.get::<_, i64>("pay_on_delivery")? == 1,
            delivery_fee: row.get("shop_delivery_fee")?,
        })
    }

    pub fn mpesa_json(&self) -> Option<Value> {
        (!self.mpesa_kind.is_empty()).then(|| json!({
            "kind": self.mpesa_kind,
            "number": self.mpesa_number,
            "account": self.mpesa_account,
            "name": self.mpesa_name,
        }))
    }

    pub fn json(&self) -> Value {
        json!({ "mpesa": self.mpesa_json(), "on_delivery": self.on_delivery })
    }

    /// The way this customer pays. With only one way there is nothing to choose.
    fn choice(&self, asked: Option<&String>) -> Option<&'static str> {
        let mpesa = !self.mpesa_kind.is_empty();
        match asked.map(String::as_str) {
            Some("mpesa") if mpesa => Some("mpesa"),
            Some("on_delivery") if self.on_delivery => Some("on_delivery"),
            None if mpesa && !self.on_delivery => Some("mpesa"),
            None if self.on_delivery && !mpesa => Some("on_delivery"),
            _ => None,
        }
    }
}

/// The columns `Payments::from_row` reads, from a shop called `s`.
pub const PAYMENT_COLUMNS: &str =
    "s.mpesa_kind, s.mpesa_number, s.mpesa_account, s.mpesa_name, s.pay_on_delivery, s.delivery_fee AS shop_delivery_fee";

struct Line {
    product_id: String,
    name: String,
    image: Option<String>,
    price: i64,
    quantity: i64,
    stock: Option<i64>,
}

/// What one shop sells to this customer.
struct Part {
    shop_id: i64,
    shop: String,
    payments: Payments,
    lines: Vec<Line>,
}

impl Part {
    fn goods(&self) -> i64 {
        self.lines.iter().map(|line| line.price * line.quantity).sum()
    }

    fn total(&self) -> i64 {
        self.goods() + self.payments.delivery_fee.unwrap_or(0)
    }

    fn json(&self) -> Value {
        json!({
            "id": self.shop_id,
            "name": self.shop,
            "lines": self.lines.iter().map(|line| json!({
                "product_id": line.product_id,
                "name": line.name,
                "image": line.image,
                "price": line.price,
                "quantity": line.quantity,
                "amount": line.price * line.quantity,
                "stock": line.stock,
            })).collect::<Vec<_>>(),
            "goods": self.goods(),
            "delivery_fee": self.payments.delivery_fee,
            "total": self.total(),
            "payment": self.payments.json(),
        })
    }
}

/// A product in the cart that cannot be ordered like this.
struct Problem {
    status: StatusCode,
    product_id: String,
    message: String,
    stock: Option<i64>,
}

impl Problem {
    fn too_few(product_id: &str, name: &str, stock: i64) -> Problem {
        let message = if stock == 0 { format!("{name} is sold out.") } else { format!("Only {stock} left of {name}.") };
        Problem { status: StatusCode::CONFLICT, product_id: product_id.into(), message, stock: Some(stock) }
    }

    fn json(&self) -> Value {
        json!({ "error": self.message, "product_id": self.product_id, "stock": self.stock })
    }
}

impl From<Problem> for ApiError {
    fn from(problem: Problem) -> ApiError {
        (problem.status, Json(problem.json()))
    }
}

struct Cart {
    parts: Vec<Part>,
    problems: Vec<Problem>,
}

impl Cart {
    fn total(&self) -> i64 {
        self.parts.iter().map(Part::total).sum()
    }

    fn json(&self) -> Value {
        json!({
            "shops": self.parts.iter().map(Part::json).collect::<Vec<_>>(),
            "total": self.total(),
            "problems": self.problems.iter().map(Problem::json).collect::<Vec<_>>(),
        })
    }
}

fn bad(message: &str) -> ApiError {
    error(StatusCode::BAD_REQUEST, message)
}

/// Adds up repeated lines, so the same cart always reads the same.
fn merged(items: Vec<OrderItem>) -> Result<Vec<OrderItem>, ApiError> {
    if items.is_empty() {
        return Err(bad("Your cart is empty."));
    }
    let mut lines: Vec<OrderItem> = Vec::new();
    for item in items {
        if !(1..=MOST_OF_ONE).contains(&item.quantity) {
            return Err(bad("You can order 1 to 99 of one product."));
        }
        match lines.iter_mut().find(|line| line.product_id == item.product_id) {
            Some(line) => line.quantity += item.quantity,
            None => lines.push(item),
        }
        if lines.len() > MOST_PRODUCTS {
            return Err(bad("You can order up to 50 different products at once."));
        }
        if lines.iter().any(|line| line.quantity > MOST_OF_ONE) {
            return Err(bad("You can order 1 to 99 of one product."));
        }
    }
    Ok(lines)
}

/// Looks up every product of the cart as it is sold right now.
fn price(conn: &Connection, items: &[OrderItem]) -> Result<Cart, ApiError> {
    let marks = (1..=items.len()).map(|n| format!("?{n}")).collect::<Vec<_>>().join(", ");
    let ids: Vec<_> = items.iter().map(|item| crate::database::Bind::param(&item.product_id)).collect();
    let mut sold: HashMap<String, (i64, String, Payments, Line)> = conn
        .prepare(&format!(
            "SELECT p.id, p.name, p.image, p.price, p.stock, s.id AS shop_id, s.name AS shop_name, {PAYMENT_COLUMNS}
             FROM products p JOIN shops s ON s.id = p.shop_id WHERE s.status = 'active' AND p.id IN ({marks})"
        ))
        .and_then(|mut statement| {
            statement
                .query_map(ids, |row| {
                    let line = Line {
                        product_id: row.get("id")?,
                        name: row.get("name")?,
                        image: row.get("image")?,
                        price: row.get("price")?,
                        quantity: 0,
                        stock: row.get("stock")?,
                    };
                    Ok((line.product_id.clone(), (row.get("shop_id")?, row.get("shop_name")?, Payments::from_row(row)?, line)))
                })?
                .collect()
        })
        .map_err(db_error)?;
    let mut cart = Cart { parts: Vec::new(), problems: Vec::new() };
    for item in items {
        let Some((shop_id, shop, payments, mut line)) = sold.remove(&item.product_id) else {
            cart.problems.push(Problem {
                status: StatusCode::NOT_FOUND,
                product_id: item.product_id.clone(),
                message: "A product in your cart is no longer for sale.".into(),
                stock: None,
            });
            continue;
        };
        line.quantity = item.quantity.into();
        if let Some(stock) = line.stock.filter(|stock| *stock < line.quantity) {
            cart.problems.push(Problem::too_few(&line.product_id, &line.name, stock));
        }
        match cart.parts.iter_mut().find(|part| part.shop_id == shop_id) {
            Some(part) => part.lines.push(line),
            None => cart.parts.push(Part { shop_id, shop, payments, lines: vec![line] }),
        }
    }
    cart.parts.sort_by_key(|part| part.shop_id);
    Ok(cart)
}

#[derive(Deserialize)]
pub struct Quote {
    items: Vec<OrderItem>,
}

/// What a cart costs right now, shop by shop, with the ways to pay. Nothing is stored.
pub async fn quote(State(app): State<Arc<App>>, Json(body): Json<Quote>) -> Result<Json<Value>, ApiError> {
    let items = merged(body.items)?;
    let conn = app.conn()?;
    Ok(Json(price(&conn, &items)?.json()))
}

#[derive(Deserialize)]
pub struct Checkout {
    /// Made up by the page. Sending the same one again, after a lost answer, is the same checkout.
    order_id: String,
    items: Vec<OrderItem>,
    #[serde(default)]
    delivery: Delivery,
    /// How each shop is paid, by shop id: "mpesa" or "on_delivery".
    #[serde(default)]
    payments: HashMap<String, String>,
    /// The total the customer saw. When it no longer holds, the customer is asked again.
    #[serde(default)]
    expected_total: Option<i64>,
    /// The guided tour: everything is checked, nothing is ordered.
    #[serde(default)]
    practice: bool,
}

pub enum Outcome {
    /// What would have been ordered.
    Practice(Value),
    /// The orders, one for each shop, and what the shopper's own record remembers.
    Placed(Vec<i64>, crate::Order),
}

/// Places the orders of one checkout: all of them, or none.
pub fn place(tx: &Transaction, visitor: &Visitor, checkout: Checkout) -> Result<Outcome, ApiError> {
    if !crate::valid_id(&checkout.order_id) {
        return Err(bad("Invalid order reference."));
    }
    let items = merged(checkout.items)?;
    let delivery = checkout.delivery.validated()?;
    // The same checkout sent twice at once must not be placed twice.
    tx.take_turns(&visitor.key).map_err(db_error)?;
    let remembered = |total: i64, items: Vec<OrderItem>| crate::Order {
        id: checkout.order_id.clone(),
        product_id: items[0].product_id.clone(),
        amount: total,
        items,
    };
    let earlier: Vec<(i64, i64)> = tx
        .prepare("SELECT id, total FROM orders WHERE shopper_key = ?1 AND checkout = ?2 ORDER BY id")
        .and_then(|mut s| s.query_map(params![visitor.key, checkout.order_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(db_error)?;
    if !earlier.is_empty() {
        let mut before: Vec<(String, u32)> = tx
            .prepare("SELECT i.product_id, i.quantity FROM order_items i JOIN orders o ON o.id = i.order_id WHERE o.shopper_key = ?1 AND o.checkout = ?2")
            .and_then(|mut s| s.query_map(params![visitor.key, checkout.order_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(db_error)?;
        let mut now: Vec<(String, u32)> = items.iter().map(|item| (item.product_id.clone(), item.quantity)).collect();
        before.sort();
        now.sort();
        if before != now {
            return Err(error(StatusCode::CONFLICT, "Order reference already used."));
        }
        let changed = tx
            .prepare("SELECT id, shop_id, status, payment_method, customer_name, phone, address, note FROM orders WHERE shopper_key = ?1 AND checkout = ?2 ORDER BY id")
            .and_then(|mut s| {
                s.query_map(params![visitor.key, checkout.order_id], |r| {
                    let method: String = r.get("payment_method")?;
                    let asked = r.get::<_, Option<i64>>("shop_id")?.and_then(|shop| checkout.payments.get(&shop.to_string()));
                    let placed = Delivery { name: r.get("customer_name")?, phone: r.get("phone")?, address: r.get("address")?, note: r.get("note")? };
                    let same = r.get::<_, String>("status")? != "cancelled" && asked.is_none_or(|asked| *asked == method) && placed == delivery;
                    Ok((!same).then_some(orders::number(r.get("id")?)))
                })?
                .collect::<Result<Vec<_>, _>>()
            })
            .map_err(db_error)?;
        let changed: Vec<String> = changed.into_iter().flatten().collect();
        // Answering "placed" would hide that the new address never reached the shop.
        if !changed.is_empty() {
            let message = format!(
                "You already ordered this cart: see {} under Account › My orders. Nothing new was ordered. To order it once more, press the button again.",
                changed.join(" and ")
            );
            return Err((StatusCode::CONFLICT, Json(json!({ "error": message, "ordered": changed }))));
        }
        let total = earlier.iter().map(|(_, total)| total).sum();
        return Ok(Outcome::Placed(earlier.into_iter().map(|(id, _)| id).collect(), remembered(total, items)));
    }

    let mut cart = price(tx, &items)?;
    if !cart.problems.is_empty() {
        return Err(cart.problems.remove(0).into());
    }
    let total = cart.total();
    if checkout.expected_total.is_some_and(|expected| expected != total) {
        let message = "Prices have changed since you opened the checkout. Look at the new total and order again.";
        return Err((StatusCode::CONFLICT, Json(json!({ "error": message, "total": total }))));
    }
    // Nothing is paid in a practice, so there is nothing to choose either.
    if checkout.practice {
        return Ok(Outcome::Practice(cart.json()));
    }
    let mut methods = Vec::new();
    for part in &cart.parts {
        let asked = checkout.payments.get(&part.shop_id.to_string());
        methods.push(part.payments.choice(asked).ok_or_else(|| {
            let message = format!("Choose how to pay {}.", part.shop);
            (StatusCode::BAD_REQUEST, Json(json!({ "error": message, "shop_id": part.shop_id })))
        })?);
    }

    take_stock(tx, &cart)?;
    let now = store::now();
    let mut placed = Vec::new();
    for (part, method) in cart.parts.iter().zip(methods) {
        let reference = format!("{}.{}", checkout.order_id, part.shop_id);
        tx.execute(
            "INSERT INTO orders (ref, checkout, shopper_key, user_id, shop_id, customer_name, phone, address, note, delivery_fee, total, payment_method, payment_status, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'unpaid', 'placed', ?13, ?13)",
            params![
                reference, checkout.order_id, visitor.key, visitor.user_id(), part.shop_id, delivery.name, delivery.phone,
                delivery.address, delivery.note, part.payments.delivery_fee, part.total(), method, now
            ],
        )
        .map_err(db_error)?;
        let id = tx.last_insert_rowid();
        for line in &part.lines {
            let taken = if line.stock.is_some() { line.quantity } else { 0 };
            tx.execute(
                "INSERT INTO order_items (order_id, product_id, name, shop_id, shop_name, price, quantity, image, stock_taken)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, line.product_id, line.name, part.shop_id, part.shop, line.price, line.quantity, line.image, taken],
            )
            .map_err(db_error)?;
        }
        orders::log(tx, id, "status", "placed", "", "customer").map_err(db_error)?;
        placed.push(id);
    }
    Ok(Outcome::Placed(placed, remembered(total, items)))
}

/// Takes the products from the stock. Each step only succeeds while enough is left, so the last
/// piece goes to one customer. Always in the order of the ids: two checkouts then never wait for
/// each other in a circle.
fn take_stock(tx: &Transaction, cart: &Cart) -> Result<(), ApiError> {
    let mut lines: Vec<&Line> = cart.parts.iter().flat_map(|part| &part.lines).filter(|line| line.stock.is_some()).collect();
    lines.sort_by(|a, b| a.product_id.cmp(&b.product_id));
    for line in lines {
        let taken = tx
            .execute("UPDATE products SET stock = stock - ?1 WHERE id = ?2 AND stock >= ?1", params![line.quantity, line.product_id])
            .map_err(db_error)?;
        if taken == 0 {
            let left: Option<i64> = tx
                .query_row("SELECT stock FROM products WHERE id = ?1", [&line.product_id], |r| r.get(0))
                .or_else(|cause| if cause == rusqlite::Error::QueryReturnedNoRows { Ok(None) } else { Err(cause) })
                .map_err(db_error)?;
            return Err(Problem::too_few(&line.product_id, &line.name, left.unwrap_or(0)).into());
        }
    }
    Ok(())
}
