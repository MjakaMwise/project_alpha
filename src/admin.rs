// The pages behind the shop: shops, their products and payment settings, product images, users.
// Admins see everything. Shop owners see their own shops; what belongs to others does not exist
// for them.
use crate::{
    ApiError, App, Product,
    auth::{self, ROLES, Staff, User, db_error, random_token, require_admin, require_staff},
    checkout::{PAYMENT_COLUMNS, Payments},
    error, store,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use crate::database::{Connection, params};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{collections::HashMap, fs, sync::Arc};

type Search = Query<HashMap<String, String>>;

fn bad(message: &str) -> ApiError {
    error(StatusCode::BAD_REQUEST, message)
}

fn not_found(message: &str) -> ApiError {
    error(StatusCode::NOT_FOUND, message)
}

fn like(query: &Search) -> String {
    let q = query.get("q").map(|q| q.trim()).unwrap_or("");
    format!("%{}%", q.replace(['%', '_'], ""))
}

fn slugify(text: &str, separator: char) -> String {
    let mut slug = String::new();
    for c in text.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with(separator) {
            slug.push(separator);
        }
    }
    slug.trim_end_matches(separator).chars().take(60).collect()
}

fn text(value: Option<String>, max: usize, field: &str) -> Result<String, ApiError> {
    let value = value.unwrap_or_default().trim().to_string();
    if value.chars().count() > max {
        return Err(bad(&format!("{field} is too long (up to {max} characters).")));
    }
    Ok(value)
}

fn required(value: Option<String>, max: usize, field: &str) -> Result<String, ApiError> {
    let value = text(value, max, field)?;
    if value.is_empty() {
        return Err(bad(&format!("{field} is required.")));
    }
    Ok(value)
}

/* ---------- shops ---------- */

#[derive(Deserialize)]
pub struct ShopInput {
    name: Option<String>,
    slug: Option<String>,
    description: Option<String>,
    owner_id: Option<i64>,
    status: Option<String>,
}

/// One shop this person works for.
fn shop_json(conn: &Connection, staff: &Staff, id: i64) -> Result<Value, ApiError> {
    let shops = list_shop_rows(conn, staff, Some(id), "%%")?;
    shops.into_iter().next().ok_or_else(|| not_found("Shop not found."))
}

fn list_shop_rows(conn: &Connection, staff: &Staff, id: Option<i64>, pattern: &str) -> Result<Vec<Value>, ApiError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT s.id, s.name, s.slug, s.description, s.status, s.created_at, s.owner_id, {PAYMENT_COLUMNS},
                    u.name AS owner_name, u.email AS owner_email,
                    (SELECT COUNT(*) FROM products p WHERE p.shop_id = s.id) AS product_count,
                    (SELECT COUNT(*) FROM orders o WHERE o.shop_id = s.id AND o.status NOT IN ('delivered', 'cancelled')) AS open_orders
             FROM shops s LEFT JOIN users u ON u.id = s.owner_id
             WHERE (?1 IS NULL OR s.id = ?1)
               AND (s.name LIKE ?2 OR s.slug LIKE ?2 OR IFNULL(u.email, '') LIKE ?2 OR IFNULL(u.name, '') LIKE ?2)
               AND (?3 IS NULL OR s.owner_id = ?3)
             ORDER BY s.id"
        ))
        .map_err(db_error)?;
    let rows = statement
        .query_map(params![id, pattern, staff.only()], |row| {
            let owner_id: Option<i64> = row.get("owner_id")?;
            let payments = Payments::from_row(row)?;
            Ok(json!({
                "id": row.get::<_, i64>("id")?,
                "name": row.get::<_, String>("name")?,
                "slug": row.get::<_, String>("slug")?,
                "description": row.get::<_, String>("description")?,
                "status": row.get::<_, String>("status")?,
                "created_at": row.get::<_, i64>("created_at")?,
                "product_count": row.get::<_, i64>("product_count")?,
                "open_orders": row.get::<_, i64>("open_orders")?,
                "payment": payments.json(),
                "delivery_fee": payments.delivery_fee,
                "owner": owner_id.map(|id| -> rusqlite::Result<Value> { Ok(json!({
                    "id": id,
                    "name": row.get::<_, String>("owner_name")?,
                    "email": row.get::<_, String>("owner_email")?,
                })) }).transpose()?,
            }))
        })
        .map_err(db_error)?;
    rows.collect::<Result<_, _>>().map_err(db_error)
}

pub async fn list_shops(State(app): State<Arc<App>>, headers: HeaderMap, query: Search) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let staff = require_staff(&conn, &headers)?;
    Ok(Json(json!({ "shops": list_shop_rows(&conn, &staff, None, &like(&query))? })))
}

/// Checks a shop form, and makes a newly assigned shopper a shop owner.
fn shop_fields(conn: &Connection, input: ShopInput) -> Result<(String, String, String, Option<i64>, String), ApiError> {
    let name = required(input.name, 80, "Shop name")?;
    let slug = match input.slug.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        Some(slug) => {
            if slug.len() > 60 || !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(bad("The web address may only use lowercase letters, numbers and dashes."));
            }
            slug
        }
        None => slugify(&name, '-'),
    };
    if slug.is_empty() {
        return Err(bad("Give the shop a name with some letters or numbers."));
    }
    let description = text(input.description, 500, "Description")?;
    let status = input.status.unwrap_or_else(|| "active".into());
    if status != "active" && status != "suspended" {
        return Err(bad("Status must be active or suspended."));
    }
    if let Some(owner) = input.owner_id {
        let role: Option<String> = conn
            .query_row("SELECT role FROM users WHERE id = ?1", [owner], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        match role.as_deref() {
            None => return Err(bad("That owner account does not exist.")),
            Some("shopper") => {
                conn.execute("UPDATE users SET role = 'shop_owner' WHERE id = ?1", [owner]).map_err(db_error)?;
            }
            Some(_) => {}
        }
    }
    Ok((name, slug, description, input.owner_id, status))
}

fn slug_taken(result: rusqlite::Result<usize>) -> Result<usize, ApiError> {
    match result {
        Err(rusqlite::Error::SqliteFailure(failure, _)) if failure.code == rusqlite::ErrorCode::ConstraintViolation => {
            Err(error(StatusCode::CONFLICT, "Another shop already uses that web address."))
        }
        other => other.map_err(db_error),
    }
}

pub async fn create_shop(State(app): State<Arc<App>>, headers: HeaderMap, Json(input): Json<ShopInput>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_admin(&conn, &headers)?;
    let (name, slug, description, owner, status) = shop_fields(&conn, input)?;
    slug_taken(conn.execute(
        "INSERT INTO shops (name, slug, description, owner_id, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![name, slug, description, owner, status, store::now()],
    ))?;
    let shop = shop_json(&conn, &staff, conn.last_insert_rowid())?;
    conn.commit().map_err(db_error)?;
    Ok((StatusCode::CREATED, Json(shop)))
}

pub async fn update_shop(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<ShopInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_admin(&conn, &headers)?;
    shop_json(&conn, &staff, id)?;
    let (name, slug, description, owner, status) = shop_fields(&conn, input)?;
    slug_taken(conn.execute(
        "UPDATE shops SET name = ?1, slug = ?2, description = ?3, owner_id = ?4, status = ?5 WHERE id = ?6",
        params![name, slug, description, owner, status, id],
    ))?;
    let shop = shop_json(&conn, &staff, id)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(shop))
}

pub async fn delete_shop(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_admin(&conn, &headers)?;
    if shop_json(&conn, &staff, id)?["open_orders"] != 0 {
        return Err(error(StatusCode::CONFLICT, "This shop still has open orders. Deliver or cancel them first, or suspend the shop."));
    }
    conn.execute("DELETE FROM shops WHERE id = ?1", [id]).map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct PaymentInput {
    /// "till", "paybill", or empty for no M-Pesa.
    #[serde(default)]
    mpesa_kind: String,
    #[serde(default)]
    mpesa_number: String,
    #[serde(default)]
    mpesa_account: String,
    #[serde(default)]
    mpesa_name: String,
    on_delivery: bool,
    #[serde(default)]
    delivery_fee: Option<u32>,
}

/// How customers pay a shop, and what delivery costs. The shop's own owner may change it too.
pub async fn update_payment(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<PaymentInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_staff(&conn, &headers)?;
    shop_json(&conn, &staff, id)?;
    let (number, account, name) = match input.mpesa_kind.as_str() {
        "" if !input.on_delivery => return Err(bad("Choose at least one way to pay: M-Pesa, on delivery, or both.")),
        "" => Default::default(),
        "till" | "paybill" => {
            let number: String = input.mpesa_number.chars().filter(|c| !c.is_whitespace()).collect();
            if !(5..=10).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad("Enter the till or paybill number, digits only."));
            }
            let account = if input.mpesa_kind == "paybill" { text(Some(input.mpesa_account), 30, "Account number")? } else { String::new() };
            (number, account, text(Some(input.mpesa_name), 80, "M-Pesa name")?)
        }
        _ => return Err(bad("M-Pesa must be a till or a paybill number.")),
    };
    if input.delivery_fee.is_some_and(|fee| fee > 1_000_000) {
        return Err(bad("The delivery cost can be up to 1,000,000 KSh."));
    }
    conn.execute(
        "UPDATE shops SET mpesa_kind = ?1, mpesa_number = ?2, mpesa_account = ?3, mpesa_name = ?4, pay_on_delivery = ?5, delivery_fee = ?6 WHERE id = ?7",
        params![input.mpesa_kind, number, account, name, i64::from(input.on_delivery), input.delivery_fee, id],
    )
    .map_err(db_error)?;
    let shop = shop_json(&conn, &staff, id)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(shop))
}

/* ---------- products ---------- */

#[derive(Deserialize)]
pub struct ProductInput {
    name: Option<String>,
    r#type: Option<String>,
    vessel: Option<String>,
    description: Option<String>,
    price: Option<u32>,
    height_cm: Option<u32>,
    size: Option<String>,
    light: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    scale: Option<f64>,
    image: Option<String>,
    /// How many are left. No "stock" leaves it as it is, null stops counting.
    #[serde(default, deserialize_with = "given")]
    stock: Option<Option<u32>>,
    /// The stock the form was opened with, so a sale in the meantime is not overwritten.
    #[serde(default, deserialize_with = "given")]
    stock_was: Option<Option<u32>>,
}

fn given<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<u32>>, D::Error> {
    Option::deserialize(value).map(Some)
}

fn product_fields(id: String, input: ProductInput) -> Result<Product, ApiError> {
    let name = required(input.name, 80, "Product name")?;
    let r#type = required(input.r#type, 40, "Category")?;
    let price = input.price.ok_or_else(|| bad("Price is required."))?;
    if !(1..=10_000_000).contains(&price) {
        return Err(bad("Price must be between 1 and 10,000,000 KSh."));
    }
    let height_cm = input.height_cm.ok_or_else(|| bad("Height is required."))?;
    if !(5..=300).contains(&height_cm) {
        return Err(bad("Height must be between 5 and 300 cm."));
    }
    let scale = input.scale.unwrap_or(0.3);
    if !(0.05..=1.0).contains(&scale) {
        return Err(bad("Scale must be between 0.05 and 1."));
    }
    let mut tags: Vec<String> = Vec::new();
    for tag in input.tags {
        let tag = tag.trim().to_lowercase();
        if tag.is_empty() || tags.contains(&tag) {
            continue;
        }
        if tag.chars().count() > 30 {
            return Err(bad("Each tag can be up to 30 characters."));
        }
        tags.push(tag);
    }
    if tags.len() > 8 {
        return Err(bad("Use at most 8 tags."));
    }
    let image = input.image.map(|i| i.trim().to_string()).filter(|i| !i.is_empty());
    if let Some(image) = &image {
        let allowed = image.starts_with("assets/") || image.starts_with("uploads/") || image.starts_with("https://");
        if !allowed || image.len() > 300 || image.contains("..") || image.chars().any(|c| c.is_whitespace() || "\"'<>\\".contains(c)) {
            return Err(bad("Image must be an uploaded image, an assets/ path or an https:// address."));
        }
    }
    let size = text(input.size, 40, "Size")?;
    let stock = input.stock.flatten();
    if stock.is_some_and(|stock| stock > 1_000_000) {
        return Err(bad("The number in stock can be up to 1,000,000."));
    }
    Ok(Product {
        id,
        size: if size.is_empty() { format!("{height_cm} cm tall") } else { size },
        name,
        r#type,
        vessel: text(input.vessel, 80, "Vessel")?,
        description: text(input.description, 500, "Description")?,
        price,
        height_cm,
        light: text(input.light, 80, "Light")?,
        tags,
        scale,
        image,
        stock,
        shop: None,
    })
}

pub async fn list_products(State(app): State<Arc<App>>, headers: HeaderMap, Path(shop): Path<i64>) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let staff = require_staff(&conn, &headers)?;
    shop_json(&conn, &staff, shop)?;
    let mut statement = conn
        .prepare("SELECT * FROM products WHERE shop_id = ?1 ORDER BY position, rowid")
        .map_err(db_error)?;
    let products: Vec<Product> = statement
        .query_map([shop], store::product_from_row)
        .and_then(|rows| rows.collect())
        .map_err(db_error)?;
    Ok(Json(json!({ "products": products })))
}

fn picture_missing() -> ApiError {
    bad("Add a picture of the product. Customers place it into a photo of their room.")
}

/// A product of a shop this person works for.
fn product(conn: &Connection, staff: &Staff, id: &str) -> Result<Product, ApiError> {
    conn.query_row(
        "SELECT p.* FROM products p JOIN shops s ON s.id = p.shop_id WHERE p.id = ?1 AND (?2 IS NULL OR s.owner_id = ?2)",
        params![id, staff.only()],
        store::product_from_row,
    )
    .optional()
    .map_err(db_error)?
    .ok_or_else(|| not_found("Product not found."))
}

pub async fn create_product(State(app): State<Arc<App>>, headers: HeaderMap, Path(shop): Path<i64>, Json(input): Json<ProductInput>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_staff(&conn, &headers)?;
    shop_json(&conn, &staff, shop)?;
    let mut product = product_fields(String::new(), input)?;
    if product.image.is_none() {
        return Err(picture_missing());
    }
    // Product ids are shared by the shopper app (saves, orders, image names), so keep them unique
    // and stable. An id from an earlier order is never used for something else.
    conn.take_turns("product ids").map_err(db_error)?;
    let base = match slugify(&product.name, '_') {
        base if base.is_empty() => "product".to_string(),
        base => base,
    };
    let exists = |id: &str| -> Result<bool, ApiError> {
        Ok(conn
            .query_row("SELECT 1 FROM products WHERE id = ?1 UNION SELECT 1 FROM order_items WHERE product_id = ?1", [id], |_| Ok(()))
            .optional()
            .map_err(db_error)?
            .is_some())
    };
    let mut id = base.clone();
    let mut n = 2;
    while exists(&id)? {
        id = format!("{base}_{n}");
        n += 1;
    }
    product.id = id;
    let position: i64 = conn
        .query_row("SELECT IFNULL(MAX(position), -1) + 1 FROM products WHERE shop_id = ?1", [shop], |r| r.get(0))
        .map_err(db_error)?;
    store::insert_product(&conn, shop, position, &product).map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    Ok((StatusCode::CREATED, Json(json!(product))))
}

pub async fn update_product(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>, Json(input): Json<ProductInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let staff = require_staff(&conn, &headers)?;
    let before = product(&conn, &staff, &id)?;
    let (stock, stock_was) = (input.stock, input.stock_was);
    let fields = product_fields(id.clone(), input)?;
    // The products of the first catalog have no picture here: theirs is assets/<id>.webp.
    if fields.image.is_none() && before.image.is_some() {
        return Err(picture_missing());
    }
    conn.execute(
        "UPDATE products SET name = ?1, type = ?2, vessel = ?3, description = ?4, price = ?5, height_cm = ?6,
         size = ?7, light = ?8, tags = ?9, scale = ?10, image = ?11 WHERE id = ?12",
        params![
            fields.name, fields.r#type, fields.vessel, fields.description, fields.price, fields.height_cm,
            fields.size, fields.light, serde_json::to_string(&fields.tags).unwrap_or_default(), fields.scale,
            fields.image, id
        ],
    )
    .map_err(db_error)?;
    if let Some(stock) = stock {
        let expected = stock_was.unwrap_or(product(&conn, &staff, &id)?.stock);
        let changed = conn
            .execute("UPDATE products SET stock = ?1 WHERE id = ?2 AND stock IS NOT DISTINCT FROM ?3", params![stock, id, expected])
            .map_err(db_error)?;
        if changed == 0 {
            let now = product(&conn, &staff, &id)?.stock;
            let message = "The number in stock changed while this form was open. Check it and save again.";
            return Err((StatusCode::CONFLICT, Json(json!({ "error": message, "stock": now }))));
        }
    }
    let saved = product(&conn, &staff, &id)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(json!(saved)))
}

pub async fn delete_product(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let staff = require_staff(&conn, &headers)?;
    product(&conn, &staff, &id)?;
    conn.execute("DELETE FROM products WHERE id = ?1", [&id]).map_err(db_error)?;
    Ok(Json(json!({ "ok": true })))
}

/* ---------- users ---------- */

pub async fn list_users(State(app): State<Arc<App>>, headers: HeaderMap, query: Search) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    require_admin(&conn, &headers)?;
    let mut statement = conn
        .prepare("SELECT id, name, email, role, created_at FROM users WHERE name LIKE ?1 OR email LIKE ?1 ORDER BY id")
        .map_err(db_error)?;
    let users: Vec<User> = statement
        .query_map([like(&query)], User::from_row)
        .and_then(|rows| rows.collect())
        .map_err(db_error)?;
    Ok(Json(json!({ "users": users })))
}

#[derive(Deserialize)]
pub struct RoleInput {
    role: String,
}

pub async fn update_user(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<RoleInput>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    // Two admins who remove each other at the same moment must not leave the shop without one.
    conn.take_turns("admins").map_err(db_error)?;
    let me = require_admin(&conn, &headers)?;
    if !ROLES.contains(&input.role.as_str()) {
        return Err(bad("Role must be shopper, shop_owner or admin."));
    }
    let current: String = conn
        .query_row("SELECT role FROM users WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .map_err(db_error)?
        .ok_or_else(|| not_found("User not found."))?;
    if current == "admin" && input.role != "admin" {
        if id == me.id() {
            return Err(bad("You cannot remove your own admin role."));
        }
        let admins: i64 = conn
            .query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| r.get(0))
            .map_err(db_error)?;
        if admins <= 1 {
            return Err(bad("Keep at least one admin."));
        }
    }
    conn.execute("UPDATE users SET role = ?1 WHERE id = ?2", params![input.role, id]).map_err(db_error)?;
    let user = conn
        .query_row("SELECT id, name, email, role, created_at FROM users WHERE id = ?1", [id], User::from_row)
        .map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(json!(user)))
}

/// A link for someone who forgot their password. The admin sends it to them, for example by
/// WhatsApp, after making sure who is asking.
pub async fn reset_link(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<i64>) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    require_admin(&conn, &headers)?;
    let user = conn
        .query_row("SELECT id, name, email, role, created_at FROM users WHERE id = ?1", [id], User::from_row)
        .optional()
        .map_err(db_error)?
        .ok_or_else(|| not_found("User not found."))?;
    let (path, expires_at) = auth::reset_link(&conn, id).map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    Ok(Json(json!({ "path": path, "expires_at": expires_at, "user": user })))
}

/* ---------- product images ---------- */

pub async fn upload(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Result<Json<Value>, ApiError> {
    {
        let conn = app.conn()?;
        require_staff(&conn, &headers)?;
    }
    // Trust the file's first bytes, not its name or the declared type.
    let extension = if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if body.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if body.len() > 12 && &body[0..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        "webp"
    } else {
        return Err(bad("Upload a PNG, JPEG or WebP image."));
    };
    let name = format!("{}.{extension}", random_token(12));
    fs::create_dir_all(&app.uploads)
        .and_then(|()| fs::write(app.uploads.join(&name), &body))
        .map_err(|cause| {
            eprintln!("Could not store upload: {cause}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the image. Try again.")
        })?;
    Ok(Json(json!({ "url": format!("uploads/{name}") })))
}
