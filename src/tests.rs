// Tests for the whole server: ranking, accounts, shops and orders over HTTP.
use super::*;
use crate::database::Connection;
use axum::extract::ConnectInfo;
use std::{collections::BTreeMap, path::Path};
use tower::ServiceExt;

mod accounts;
mod data;
mod identity;
mod orders;
mod shops;

fn test_app() -> Vec<Product> {
    serde_json::from_str(include_str!("catalog.json")).expect("catalog")
}

fn interaction(value: Value) -> Interaction {
    serde_json::from_value(value).expect("interaction")
}

fn ids(view: &Value) -> Vec<String> {
    view["products"]
        .as_array()
        .expect("products")
        .iter()
        .map(|product| product["id"].as_str().expect("id").to_string())
        .collect()
}

#[test]
fn every_product_has_a_real_height() {
    let app = test_app();
    assert!(app.iter().all(|product| (5..=300).contains(&product.height_cm)));
}

#[test]
fn new_shopper_sees_catalog_order() {
    let app = test_app();
    let view = catalog_view(&app, &Shopper::default());
    let expected_ids: Vec<String> = app.iter().map(|p| p.id.clone()).collect();
    assert_eq!(ids(&view), expected_ids);
    assert_eq!(view["personalized"], false);
    assert!(view["top_tag"].is_null());
}

#[test]
fn saving_a_product_moves_similar_items_first() {
    let app = test_app();
    let mut shopper = Shopper::default();
    apply(&app, &mut shopper, interaction(json!({"kind": "save", "product_id": "calla", "saved": true}))).ok().expect("save");
    let view = catalog_view(&app, &shopper);
    let order = ids(&view);
    assert_eq!(order[0], "calla");
    // Orchid shares the "sculptural" tag, so it follows the callas.
    assert_eq!(order[1], "orchid");
    assert_eq!(view["personalized"], true);
    assert!(view["top_tag"].is_string());
}

#[test]
fn unsaving_removes_the_product() {
    let app = test_app();
    let mut shopper = Shopper::default();
    apply(&app, &mut shopper, interaction(json!({"kind": "save", "product_id": "fern", "saved": true}))).ok().expect("save");
    apply(&app, &mut shopper, interaction(json!({"kind": "save", "product_id": "fern", "saved": false}))).ok().expect("unsave");
    assert!(shopper.saved.is_empty());
}

#[test]
fn repeating_an_order_reference_is_idempotent_for_the_same_product() {
    let app = test_app();
    let mut shopper = Shopper::default();
    let order = json!({"kind": "demo_order", "product_id": "tulips", "order_id": "order-0001-aaaa"});
    apply(&app, &mut shopper, interaction(order.clone())).ok().expect("first");
    apply(&app, &mut shopper, interaction(order)).ok().expect("repeat");
    assert_eq!(shopper.orders.len(), 1);
}

#[test]
fn an_order_reference_cannot_be_reused_for_another_product() {
    let app = test_app();
    let mut shopper = Shopper::default();
    apply(&app, &mut shopper, interaction(json!({"kind": "demo_order", "product_id": "tulips", "order_id": "order-0001-aaaa"}))).ok().expect("first");
    let clash = apply(&app, &mut shopper, interaction(json!({"kind": "demo_order", "product_id": "fern", "order_id": "order-0001-aaaa"})));
    assert_eq!(clash.err().expect("conflict").0, StatusCode::CONFLICT);
    assert_eq!(shopper.orders.len(), 1);
}

#[test]
fn cart_order_totals_every_line() {
    let app = test_app();
    let mut shopper = Shopper::default();
    let order = json!({"kind": "cart_order", "order_id": "order-0002-bbbb", "items": [
        {"product_id": "orchid", "quantity": 1},
        {"product_id": "calla", "quantity": 2},
        {"product_id": "orchid", "quantity": 1}
    ]});
    apply(&app, &mut shopper, interaction(order)).ok().expect("cart order");
    assert_eq!(shopper.orders.len(), 1);
    assert_eq!(shopper.orders[0].amount, 4200 * 2 + 3600 * 2);
    assert_eq!(shopper.orders[0].items.len(), 2);
}

#[test]
fn cart_order_rejects_empty_unknown_and_bad_quantities() {
    let app = test_app();
    let mut shopper = Shopper::default();
    for items in [json!([]), json!([{"product_id": "nope", "quantity": 1}]), json!([{"product_id": "fern", "quantity": 0}])] {
        let result = apply(&app, &mut shopper, interaction(json!({"kind": "cart_order", "order_id": "order-0003-cccc", "items": items})));
        assert!(result.is_err());
    }
    assert!(shopper.orders.is_empty());
}

#[test]
fn cart_order_purchases_outweigh_previews() {
    let app = test_app();
    let mut shopper = Shopper::default();
    apply(&app, &mut shopper, interaction(json!({"kind": "cart_order", "order_id": "order-0004-dddd", "items": [{"product_id": "fern", "quantity": 1}]}))).ok().expect("order");
    assert_eq!(ids(&catalog_view(&app, &shopper))[0], "fern");
}

#[test]
fn old_orders_without_items_still_load() {
    let order: Order = serde_json::from_str(r#"{"id":"x","product_id":"tulips","amount":3100}"#).expect("old order");
    assert!(order.items.is_empty());
}

/* ---------- helpers for the tests over HTTP ---------- */

/// One server with its own database: a SQLite file, or a PostgreSQL database when
/// CUSTOMIZE_TEST_DATABASE_URL names a disposable server where databases may be created.
struct Server {
    router: Router,
    dir: PathBuf,
    postgres: Option<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Server {
    fn open(dir: PathBuf, postgres: Option<String>) -> Server {
        let router = router(Server::settings(&dir, postgres.as_deref())).expect("router");
        Server { router, dir, postgres }
    }

    /// Another server program on the same data.
    fn twin(&self) -> Router {
        router(Server::settings(&self.dir, self.postgres.as_deref())).expect("router")
    }

    fn settings(dir: &Path, postgres: Option<&str>) -> Settings {
        Settings {
            root: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            data: dir.to_path_buf(),
            admin: Some(("admin@example.com".into(), "admin-password".into())),
            database_url: postgres.map(String::from),
            public_url: None,
        }
    }

    /// The data behind the server, for what no page shows.
    fn database(&self) -> Database {
        match &self.postgres {
            #[cfg(not(target_os = "android"))]
            Some(url) => Database::postgres(url).expect("PostgreSQL"),
            _ => Database::sqlite(Connection::open(&self.dir.join("customize.db")).expect("data file")),
        }
    }
}

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("customize-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn server(name: &str) -> Server {
    let dir = empty_dir(name);
    let postgres = std::env::var("CUSTOMIZE_TEST_DATABASE_URL").ok().map(|url| postgres_database(&url, name));
    Server::open(dir, postgres)
}

/// Makes a fresh database with the migrations of this repository in it and returns its address.
fn postgres_database(url: &str, name: &str) -> String {
    let (address, options) = url.split_once('?').map_or((url, String::new()), |(a, o)| (a, format!("?{o}")));
    let (server, _) = address.rsplit_once('/').expect("a PostgreSQL address with a database name");
    let database = format!("customize_test_{}", name.replace('-', "_"));
    let main = Database::postgres(url).expect("PostgreSQL");
    let conn = main.get().expect("connection");
    conn.execute_batch(&format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)")).expect("drop");
    conn.execute_batch(&format!("CREATE DATABASE {database}")).expect("create");
    let url = format!("{server}/{database}{options}");
    let fresh = Database::postgres(&url).expect("PostgreSQL");
    for migration in migrations() {
        fresh.get().expect("connection").execute_batch(&migration).expect("migration");
    }
    url
}

fn migrations() -> Vec<String> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("supabase/migrations");
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).expect("migrations").map(|f| f.expect("file").path()).collect();
    files.sort();
    files.iter().map(|file| std::fs::read_to_string(file).expect("migration")).collect()
}

/// Sends one request; answers with the status, every cookie that was set, and the body.
/// The header "peer" stands for the address at the other end of the connection.
async fn exchange(router: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> (StatusCode, Vec<String>, Value) {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = match *name {
            "peer" => request.extension(ConnectInfo(SocketAddr::new(value.parse().expect("address"), 50000))),
            name => request.header(name, *value),
        };
    }
    let request = match body {
        Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .expect("request");
    let response = router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let cookies = response.headers().get_all("set-cookie").iter().map(|value| value.to_str().expect("cookie").to_string()).collect();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (status, cookies, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn call(server: &Server, method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, Option<String>, Value) {
    let headers: Vec<(&str, &str)> = cookie.map(|cookie| ("cookie", cookie)).into_iter().collect();
    let (status, cookies, body) = exchange(&server.router, method, path, &headers, body).await;
    let cookie = cookies.first().map(|value| value.split(';').next().expect("pair").to_string());
    (status, cookie, body)
}

/// One visitor with their own cookies.
#[derive(Clone)]
struct Browser {
    router: Router,
    cookies: BTreeMap<String, String>,
}

impl Browser {
    fn new(server: &Server) -> Browser {
        Browser { router: server.router.clone(), cookies: BTreeMap::new() }
    }

    async fn send(&mut self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let cookies = self.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
        let (status, set, body) = exchange(&self.router, method, path, &[("cookie", &cookies)], body).await;
        for cookie in set {
            let (name, value) = cookie.split(';').next().and_then(|pair| pair.split_once('=')).expect("pair");
            self.cookies.insert(name.into(), value.into());
        }
        (status, body)
    }

    async fn get(&mut self, path: &str) -> Value {
        let (status, body) = self.send("GET", path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body
    }

    async fn post(&mut self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send("POST", path, Some(body)).await
    }

    async fn sign_up(&mut self, email: &str) {
        let (status, body) = self.post("/api/auth/signup", json!({"name": "Amani", "email": email, "password": "green-leaves"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }

    async fn place(&mut self, order_ref: &str) -> (StatusCode, Value) {
        self.post("/api/activity", json!({
            "kind": "cart_order", "order_id": order_ref,
            "items": [{"product_id": "orchid", "quantity": 2}, {"product_id": "fern", "quantity": 1}],
            "delivery": delivery()
        })).await
    }

    async fn orders(&mut self) -> Vec<Value> {
        self.get("/api/orders/mine").await["orders"].as_array().expect("orders").clone()
    }
}

fn delivery() -> Value {
    json!({"name": "Amani", "phone": "0712 345 678", "address": "Westlands, Nairobi", "note": "Gate B"})
}

async fn login(server: &Server, email: &str, password: &str) -> String {
    let (status, cookie, _) = call(server, "POST", "/api/auth/login", None, Some(json!({"email": email, "password": password}))).await;
    assert_eq!(status, StatusCode::OK);
    cookie.expect("session cookie")
}
