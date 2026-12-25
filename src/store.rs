// SQLite storage: users, sessions, shops, their products and shopper activity.
use crate::{Product, Shopper};
use crate::database::{Connection, Transaction, params};
#[cfg(not(target_os = "android"))]
use crate::database::Database;
use rusqlite::OptionalExtension;
use std::{collections::HashMap, fs, io, path::Path};

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('shopper', 'shop_owner', 'admin')),
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS shops (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    owner_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended')),
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS products (
    id TEXT PRIMARY KEY,
    shop_id INTEGER NOT NULL REFERENCES shops(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    type TEXT NOT NULL,
    vessel TEXT NOT NULL,
    description TEXT NOT NULL,
    price INTEGER NOT NULL,
    height_cm INTEGER NOT NULL,
    size TEXT NOT NULL,
    light TEXT NOT NULL,
    tags TEXT NOT NULL,
    scale REAL NOT NULL,
    image TEXT
);
CREATE TABLE IF NOT EXISTS shoppers (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS orders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ref TEXT NOT NULL,
    shopper_key TEXT NOT NULL,
    user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    customer_name TEXT NOT NULL DEFAULT '',
    phone TEXT NOT NULL DEFAULT '',
    address TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    total INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('placed', 'confirmed', 'preparing', 'out_for_delivery', 'delivered', 'cancelled')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (shopper_key, ref)
);
CREATE INDEX IF NOT EXISTS orders_status ON orders (status, created_at);
CREATE TABLE IF NOT EXISTS order_items (
    order_id INTEGER NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    product_id TEXT NOT NULL,
    name TEXT NOT NULL,
    shop_id INTEGER,
    shop_name TEXT NOT NULL DEFAULT '',
    price INTEGER NOT NULL,
    quantity INTEGER NOT NULL,
    image TEXT
);
CREATE TABLE IF NOT EXISTS order_events (
    order_id INTEGER NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    actor TEXT NOT NULL,
    at INTEGER NOT NULL
);
";

/// Stock, one order per shop, payment, and password reset links. PostgreSQL gets the same changes,
/// with an explanation, from supabase/migrations/202612240001_shop_orders.sql.
const SHOP_ORDERS: &str = "
ALTER TABLE products ADD COLUMN stock INTEGER CHECK (stock >= 0);
ALTER TABLE shops ADD COLUMN mpesa_kind TEXT NOT NULL DEFAULT '' CHECK (mpesa_kind IN ('', 'till', 'paybill'));
ALTER TABLE shops ADD COLUMN mpesa_number TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN mpesa_account TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN mpesa_name TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN pay_on_delivery INTEGER NOT NULL DEFAULT 1 CHECK (pay_on_delivery IN (0, 1));
ALTER TABLE shops ADD COLUMN delivery_fee INTEGER CHECK (delivery_fee >= 0);
ALTER TABLE orders ADD COLUMN shop_id INTEGER REFERENCES shops(id) ON DELETE SET NULL;
ALTER TABLE orders ADD COLUMN checkout TEXT NOT NULL DEFAULT '';
ALTER TABLE orders ADD COLUMN delivery_fee INTEGER;
ALTER TABLE orders ADD COLUMN payment_method TEXT NOT NULL DEFAULT '' CHECK (payment_method IN ('', 'mpesa', 'on_delivery'));
ALTER TABLE orders ADD COLUMN payment_status TEXT NOT NULL DEFAULT '' CHECK (payment_status IN ('', 'unpaid', 'submitted', 'paid', 'refund_due', 'refunded'));
ALTER TABLE orders ADD COLUMN mpesa_code TEXT NOT NULL DEFAULT '';
ALTER TABLE order_items ADD COLUMN stock_taken INTEGER NOT NULL DEFAULT 0;
ALTER TABLE order_events ADD COLUMN kind TEXT NOT NULL DEFAULT 'status' CHECK (kind IN ('status', 'payment'));
CREATE TABLE password_resets (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE INDEX sessions_user_id ON sessions (user_id);
CREATE INDEX shops_owner_id ON shops (owner_id);
CREATE INDEX products_shop_id ON products (shop_id, position);
CREATE INDEX order_items_order_id ON order_items (order_id);
CREATE INDEX order_events_order_id ON order_events (order_id);
CREATE INDEX orders_user_id ON orders (user_id);
CREATE INDEX orders_shop_id ON orders (shop_id, status);
CREATE INDEX orders_checkout ON orders (shopper_key, checkout);
CREATE UNIQUE INDEX orders_mpesa_code ON orders (mpesa_code) WHERE mpesa_code <> '';
CREATE INDEX password_resets_user_id ON password_resets (user_id);
UPDATE orders SET checkout = ref;
UPDATE orders SET user_id = NULL WHERE user_id IS NOT NULL AND shopper_key <> 'user-' || user_id;
";

/// An earlier order with products of one single shop belongs to that shop. The rest stays with the
/// admins.
pub const SHOP_OF_EARLIER_ORDERS: &str = "
UPDATE orders SET shop_id = (SELECT MIN(i.shop_id) FROM order_items i WHERE i.order_id = orders.id)
 WHERE shop_id IS NULL
   AND (SELECT COUNT(DISTINCT COALESCE(i.shop_id, -1)) FROM order_items i WHERE i.order_id = orders.id) = 1
   AND EXISTS (SELECT 1 FROM shops s JOIN order_items i ON i.shop_id = s.id WHERE i.order_id = orders.id);
";

/// Brings a data file from an earlier version up to date: completely, or not at all.
fn upgrade(conn: &mut Connection) -> rusqlite::Result<()> {
    if meta(conn, "shop_orders")? {
        return Ok(());
    }
    let tx = conn.transaction()?;
    // Another program may have done it while this one waited for its turn.
    if meta(&tx, "shop_orders")? {
        return Ok(());
    }
    tx.execute_batch(SHOP_ORDERS)?;
    tx.execute_batch(SHOP_OF_EARLIER_ORDERS)?;
    tx.execute("INSERT INTO meta (key, value) VALUES ('shop_orders', '1')", [])?;
    tx.commit()
}

/// Opens the database, creates tables, seeds the CASINI shop once and imports the old shoppers.json.
pub fn open(db_path: &Path, legacy_json: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(db_path)?;
    conn.execute_batch(SCHEMA)?;
    upgrade(&mut conn)?;
    seed_catalog(&mut conn)?;
    migrate_shoppers(&mut conn, legacy_json)?;
    crate::orders::migrate_demo_orders(&mut conn)?;
    Ok(conn)
}

/// Copies a data file as it is at this moment, also while a shop is using it.
pub fn copy(from: &Path, to: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let to = to.to_str().ok_or("Use a folder name without unusual characters.")?;
    let conn = rusqlite::Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute("VACUUM INTO ?1", [to])?;
    Ok(())
}

pub fn meta(conn: &Connection, key: &str) -> rusqlite::Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM meta WHERE key = ?1", [key], |_| Ok(()))
        .optional()?
        .is_some())
}

fn seed_catalog(conn: &mut Connection) -> Result<(), Box<dyn std::error::Error>> {
    if meta(conn, "seeded")? {
        return Ok(());
    }
    let catalog: Vec<Product> = serde_json::from_str(include_str!("catalog.json"))?;
    let tx = conn.transaction()?;
    // Two servers may start on one empty database at the same moment.
    tx.take_turns("seed")?;
    if meta(&tx, "seeded")? {
        return Ok(());
    }
    tx.execute(
        "INSERT OR IGNORE INTO shops (name, slug, description, status, created_at) VALUES ('CASINI', 'casini', 'The original Customize botanical collection.', 'active', ?1)",
        [now()],
    )?;
    let shop_id: i64 = tx.query_row("SELECT id FROM shops WHERE slug = 'casini'", [], |r| r.get(0))?;
    for (position, product) in catalog.iter().enumerate() {
        insert_product(&tx, shop_id, position as i64, product)?;
    }
    tx.execute("INSERT INTO meta (key, value) VALUES ('seeded', '1')", [])?;
    tx.commit()?;
    Ok(())
}

pub fn insert_product(conn: &Connection, shop_id: i64, position: i64, p: &Product) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO products (id, shop_id, position, name, type, vessel, description, price, height_cm, size, light, tags, scale, image, stock)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            p.id, shop_id, position, p.name, p.r#type, p.vessel, p.description, p.price, p.height_cm,
            p.size, p.light, serde_json::to_string(&p.tags).unwrap_or_else(|_| "[]".into()), p.scale, p.image, p.stock
        ],
    )?;
    Ok(())
}

fn migrate_shoppers(conn: &mut Connection, legacy: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if meta(conn, "shoppers_migrated")? {
        return Ok(());
    }
    let shoppers: HashMap<String, Shopper> = match fs::read(legacy) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => HashMap::new(),
        Err(cause) => return Err(cause.into()),
    };
    let tx = conn.transaction()?;
    for (id, shopper) in &shoppers {
        tx.execute(
            "INSERT OR IGNORE INTO shoppers (id, data) VALUES (?1, ?2)",
            params![id, serde_json::to_string(shopper)?],
        )?;
    }
    tx.execute("INSERT INTO meta (key, value) VALUES ('shoppers_migrated', '1')", [])?;
    tx.commit()?;
    if !shoppers.is_empty() {
        // Keep the old file as a backup instead of deleting it.
        let _ = fs::rename(legacy, legacy.with_extension("json.migrated"));
        println!("Imported {} shoppers from {}", shoppers.len(), legacy.display());
    }
    Ok(())
}

pub fn product_from_row(row: &crate::database::Row) -> rusqlite::Result<Product> {
    let tags: String = row.get("tags")?;
    Ok(Product {
        id: row.get("id")?,
        name: row.get("name")?,
        r#type: row.get("type")?,
        vessel: row.get("vessel")?,
        description: row.get("description")?,
        price: row.get("price")?,
        height_cm: row.get("height_cm")?,
        size: row.get("size")?,
        light: row.get("light")?,
        tags: serde_json::from_str(&tags).unwrap_or_default(),
        scale: row.get("scale")?,
        image: row.get("image")?,
        stock: row.get("stock")?,
        shop: row.get("shop_name").ok(),
    })
}

/// Every product from active shops, in shop then display order.
pub fn active_products(conn: &Connection) -> rusqlite::Result<Vec<Product>> {
    let mut statement = conn.prepare_cached(
        "SELECT p.*, s.name AS shop_name FROM products p JOIN shops s ON s.id = p.shop_id
         WHERE s.status = 'active' ORDER BY s.id, p.position, p.rowid",
    )?;
    let rows = statement.query_map([], product_from_row)?;
    rows.collect()
}

pub fn load_shopper(conn: &Connection, key: &str) -> rusqlite::Result<Shopper> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM shoppers WHERE id = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default())
}

pub fn save_shopper(conn: &Connection, key: &str, shopper: &Shopper) -> rusqlite::Result<()> {
    let data = serde_json::to_string(shopper).expect("shopper serializes");
    conn.execute(
        "INSERT INTO shoppers (id, data) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET data = excluded.data",
        params![key, data],
    )?;
    Ok(())
}

/// Moves the previews, saves and orders of one record into another: a guest who signs in.
pub fn adopt(tx: &Transaction, from: &str, to: &str, user_id: Option<i64>) -> rusqlite::Result<()> {
    tx.take_turns(from)?;
    tx.take_turns(to)?;
    let old = load_shopper(tx, from)?;
    let mut new = load_shopper(tx, to)?;
    for (product, count) in old.previews {
        let entry = new.previews.entry(product).or_default();
        *entry = (*entry).max(count).min(3);
    }
    new.saved.extend(old.saved);
    for order in old.orders {
        if !new.orders.iter().any(|o| o.id == order.id) {
            new.orders.push(order);
        }
    }
    save_shopper(tx, to, &new)?;
    tx.execute("DELETE FROM shoppers WHERE id = ?1", [from])?;
    tx.execute(
        "UPDATE orders SET shopper_key = ?1, user_id = ?2 WHERE shopper_key = ?3
         AND NOT EXISTS (SELECT 1 FROM orders existing WHERE existing.shopper_key = ?1 AND existing.ref = orders.ref)",
        params![to, user_id, from],
    )?;
    Ok(())
}

/// Opens the central server database. A configured connection must never fall back to SQLite.
#[cfg(not(target_os = "android"))]
pub fn open_postgres(url: &str) -> Result<Database, Box<dyn std::error::Error>> {
    let db = Database::postgres(url)
        .map_err(|cause| format!("No connection to PostgreSQL: {cause}. Check CUSTOMIZE_DATABASE_URL and that the database is running."))?;
    let mut conn = db.get()?;
    // Tables are installed explicitly with the migrations, never by an application request.
    let ready: i64 = conn.query_row(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'customize' AND table_name IN ('meta', 'password_resets')",
        [],
        |r| r.get(0),
    )?;
    if ready < 2 {
        return Err("The PostgreSQL database is not up to date. Apply the files in supabase/migrations, in order, and start again.".into());
    }
    seed_catalog(&mut conn)?;
    drop(conn);
    Ok(db)
}
