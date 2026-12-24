// Tests for the whole server: ranking, accounts, shops and orders over HTTP.
use super::*;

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
    let view = catalog_view(&app, &Shopper::default()).0;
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
    let view = catalog_view(&app, &shopper).0;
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
    assert_eq!(ids(&catalog_view(&app, &shopper).0)[0], "fern");
}

#[test]
fn old_orders_without_items_still_load() {
    let order: Order = serde_json::from_str(r#"{"id":"x","product_id":"tulips","amount":3100}"#).expect("old order");
    assert!(order.items.is_empty());
}

/* ---------- HTTP: accounts, admin, shops ---------- */

use tower::ServiceExt;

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
    /// Another server program on the same data.
    fn router(dir: &std::path::Path, postgres: Option<&str>) -> Router {
        router_with_database(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            dir.join("shoppers.json"),
            Some(("admin@example.com".into(), "admin-password".into())),
            postgres,
        )
        .expect("router")
    }

    /// The data behind the server, for what no page shows.
    #[allow(dead_code)]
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
    Server { router: Server::router(&dir, postgres.as_deref()), dir, postgres }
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

async fn call(server: &Server, method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, Option<String>, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    let request = match body {
        Some(body) => request.header("content-type", "application/json").body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    }
    .expect("request");
    let response = server.router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let cookie = response
        .headers()
        .get("set-cookie")
        .map(|value| value.to_str().expect("cookie").split(';').next().expect("pair").to_string());
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (status, cookie, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn login(server: &Server, email: &str, password: &str) -> String {
    let (status, cookie, _) = call(server, "POST", "/api/auth/login", None, Some(json!({"email": email, "password": password}))).await;
    assert_eq!(status, StatusCode::OK);
    cookie.expect("session cookie")
}

#[tokio::test]
async fn signup_me_logout_and_login() {
    let server = server("signup");
    let (status, cookie, body) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Amani", "email": "Amani@Example.com", "password": "green-leaves"}))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["user"]["email"], "amani@example.com");
    assert_eq!(body["user"]["role"], "shopper");
    assert!(body["user"].get("password_hash").is_none());
    let cookie = cookie.expect("cookie");

    let (_, _, me) = call(&server, "GET", "/api/auth/me", Some(&cookie), None).await;
    assert_eq!(me["user"]["name"], "Amani");

    let (status, _, _) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Again", "email": "amani@example.com", "password": "another-pass"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, cleared, _) = call(&server, "POST", "/api/auth/logout", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared.as_deref(), Some("customize_session="));
    let (_, _, me) = call(&server, "GET", "/api/auth/me", Some(&cookie), None).await;
    assert!(me["user"].is_null(), "old session no longer works");

    login(&server, "amani@example.com", "green-leaves").await;
}

#[tokio::test]
async fn signup_rejects_bad_input() {
    let server = server("bad-input");
    for body in [
        json!({"name": "", "email": "a@b.co", "password": "long-enough"}),
        json!({"name": "A", "email": "not-an-email", "password": "long-enough"}),
        json!({"name": "A", "email": "a@b.co", "password": "short"}),
    ] {
        let (status, cookie, _) = call(&server, "POST", "/api/auth/signup", None, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(cookie.is_none());
    }
}

#[tokio::test]
async fn wrong_password_is_generic_and_rate_limited() {
    let server = server("wrong-password");
    call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Wanjiru", "email": "w@example.com", "password": "right-password"}))).await;
    let (status, cookie, wrong) = call(&server, "POST", "/api/auth/login", None, Some(json!({"email": "w@example.com", "password": "wrong-password"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(cookie.is_none());
    let (_, _, unknown) = call(&server, "POST", "/api/auth/login", None, Some(json!({"email": "nobody@example.com", "password": "wrong-password"}))).await;
    assert_eq!(wrong["error"], unknown["error"], "same message for unknown email and wrong password");
    for _ in 0..4 {
        call(&server, "POST", "/api/auth/login", None, Some(json!({"email": "w@example.com", "password": "nope-nope"}))).await;
    }
    let (status, _, _) = call(&server, "POST", "/api/auth/login", None, Some(json!({"email": "w@example.com", "password": "right-password"}))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn admin_api_needs_an_admin() {
    let server = server("admin-only");
    let (status, _, _) = call(&server, "GET", "/api/admin/shops", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, shopper, _) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Shopper", "email": "s@example.com", "password": "shopper-pass"}))).await;
    let shopper = shopper.expect("cookie");
    for (method, path, body) in [
        ("GET", "/api/admin/shops", None),
        ("POST", "/api/admin/shops", Some(json!({"name": "Sneaky"}))),
        ("GET", "/api/admin/users", None),
        ("PUT", "/api/admin/users/2", Some(json!({"role": "admin"}))),
    ] {
        let (status, _, _) = call(&server, method, path, Some(&shopper), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    let admin = login(&server, "admin@example.com", "admin-password").await;
    let (status, _, body) = call(&server, "GET", "/api/admin/shops", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["shops"][0]["slug"], "casini", "the original catalog lives in the CASINI shop");
    // The only admin cannot demote themselves.
    let (status, _, _) = call(&server, "PUT", "/api/admin/users/1", Some(&admin), Some(json!({"role": "shopper"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn shop_and_product_crud_reaches_the_catalog() {
    let server = server("shop-crud");
    let admin = login(&server, "admin@example.com", "admin-password").await;
    let shopper_id = "shopper-test-0001";
    let catalog_ids = |view: &Value| ids(view);

    let (_, owner, me) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Owner", "email": "owner@example.com", "password": "owner-pass"}))).await;
    drop(owner);
    let owner_id = me["user"]["id"].as_i64().expect("id");

    let (status, _, shop) = call(&server, "POST", "/api/admin/shops", Some(&admin), Some(json!({"name": "Nairobi Greens", "description": "Ferns and palms", "owner_id": owner_id}))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(shop["slug"], "nairobi-greens");
    assert_eq!(shop["owner"]["email"], "owner@example.com");
    let shop_id = shop["id"].as_i64().expect("shop id");
    let (status, _, _) = call(&server, "POST", "/api/admin/shops", Some(&admin), Some(json!({"name": "Nairobi Greens"}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "slug must be unique");

    let (_, _, users) = call(&server, "GET", "/api/admin/users?q=owner", Some(&admin), None).await;
    assert_eq!(users["users"][0]["role"], "shop_owner", "assigned owners become shop owners");

    let (status, _, product) = call(&server, "POST", &format!("/api/admin/shops/{shop_id}/products"), Some(&admin), Some(json!({
        "name": "Kentia Palm", "type": "Plants", "price": 5400, "height_cm": 80, "tags": ["Green", "palm"], "image": "assets/parlor_palm.webp"
    }))).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(product["id"], "kentia_palm");
    assert_eq!(product["size"], "80 cm tall");
    assert_eq!(product["tags"], json!(["green", "palm"]));

    let (status, _, _) = call(&server, "POST", &format!("/api/admin/shops/{shop_id}/products"), Some(&admin), Some(json!({"name": "Bad", "type": "Plants", "price": 0, "height_cm": 80}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, _, view) = call(&server, "GET", &format!("/api/catalog/{shopper_id}"), None, None).await;
    assert!(catalog_ids(&view).contains(&"kentia_palm".to_string()));
    assert!(catalog_ids(&view).contains(&"orchid".to_string()));

    let (status, _, edited) = call(&server, "PUT", "/api/admin/products/kentia_palm", Some(&admin), Some(json!({"name": "Kentia Palm", "type": "Plants", "price": 4900, "height_cm": 80}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited["price"], 4900);

    // A shopper can save and order the new product.
    let (status, _, _) = call(&server, "POST", &format!("/api/activity/{shopper_id}"), None, Some(json!({"kind": "save", "product_id": "kentia_palm", "saved": true}))).await;
    assert_eq!(status, StatusCode::OK);

    // Suspending hides the shop's products.
    let (status, _, _) = call(&server, "PUT", &format!("/api/admin/shops/{shop_id}"), Some(&admin), Some(json!({"name": "Nairobi Greens", "slug": "nairobi-greens", "owner_id": owner_id, "status": "suspended"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, view) = call(&server, "GET", &format!("/api/catalog/{shopper_id}"), None, None).await;
    assert!(!catalog_ids(&view).contains(&"kentia_palm".to_string()));

    let (status, _, _) = call(&server, "DELETE", "/api/admin/products/kentia_palm", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&server, "DELETE", &format!("/api/admin/shops/{shop_id}"), Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&server, "DELETE", &format!("/api/admin/shops/{shop_id}"), Some(&admin), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn signing_in_keeps_device_activity() {
    let server = server("adopt");
    let device = "device-test-0001";
    call(&server, "POST", &format!("/api/activity/{device}"), None, Some(json!({"kind": "save", "product_id": "fern", "saved": true}))).await;
    let (_, cookie, _) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Baraka", "email": "b@example.com", "password": "baraka-pass", "shopper": device}))).await;
    let cookie = cookie.expect("cookie");
    // Any device id now shows the account's saves while signed in.
    let (_, _, view) = call(&server, "GET", "/api/catalog/other-device-0002", Some(&cookie), None).await;
    assert_eq!(view["saved"], json!(["fern"]));
    let (_, _, anonymous) = call(&server, "GET", &format!("/api/catalog/{device}"), None, None).await;
    assert_eq!(anonymous["saved"], json!([]));
}

#[test]
fn old_shoppers_json_is_imported_once() {
    let dir = std::env::temp_dir().join(format!("customize-test-{}-import", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let legacy = dir.join("shoppers.json");
    std::fs::write(&legacy, r#"{"legacy-shopper-01":{"previews":{},"saved":["calla"],"orders":[]}}"#).expect("write");
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("open");
    assert!(store::load_shopper(&conn, "legacy-shopper-01").expect("load").saved.contains("calla"));
    assert!(!legacy.exists(), "old file is renamed after import");
    assert!(dir.join("shoppers.json.migrated").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/* ---------- orders ---------- */

fn delivery() -> Value {
    json!({"name": "Amani", "phone": "0712 345 678", "address": "Westlands, Nairobi", "note": "Gate B"})
}

async fn place(server: &Server, shopper: &str, cookie: Option<&str>, order_ref: &str) -> (StatusCode, Value) {
    let (status, _, body) = call(server, "POST", &format!("/api/activity/{shopper}"), cookie, Some(json!({
        "kind": "cart_order", "order_id": order_ref,
        "items": [{"product_id": "orchid", "quantity": 2}, {"product_id": "fern", "quantity": 1}],
        "delivery": delivery()
    }))).await;
    (status, body)
}

#[tokio::test]
async fn checkout_creates_a_tracked_order() {
    let server = server("orders-create");
    let shopper = "device-order-0001";
    let (status, _) = place(&server, shopper, None, "order-ref-0001").await;
    assert_eq!(status, StatusCode::OK);
    // Repeating the same checkout does not create a second order.
    place(&server, shopper, None, "order-ref-0001").await;
    let (_, _, mine) = call(&server, "GET", &format!("/api/orders/mine/{shopper}"), None, None).await;
    let orders = mine["orders"].as_array().expect("orders");
    assert_eq!(orders.len(), 1);
    let order = &orders[0];
    assert_eq!(order["number"], "CU-000001");
    assert_eq!(order["status"], "placed");
    assert_eq!(order["total"], 4200 * 2 + 2800);
    assert_eq!(order["customer"]["address"], "Westlands, Nairobi");
    assert_eq!(order["items"][0]["shop_name"], "CASINI");
    assert_eq!(order["events"][0]["status"], "placed");
    // Another device does not see it.
    let (_, _, other) = call(&server, "GET", "/api/orders/mine/device-order-0002", None, None).await;
    assert_eq!(other["orders"], json!([]));
}

#[tokio::test]
async fn checkout_rejects_bad_delivery_details() {
    let server = server("orders-bad");
    for (field, value) in [("name", ""), ("phone", "12"), ("address", "")] {
        let mut details = delivery();
        details[field] = json!(value);
        let (status, _, _) = call(&server, "POST", "/api/activity/device-order-0003", None, Some(json!({
            "kind": "cart_order", "order_id": "order-ref-0003", "items": [{"product_id": "fern", "quantity": 1}], "delivery": details
        }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
    }
    let (_, _, mine) = call(&server, "GET", "/api/orders/mine/device-order-0003", None, None).await;
    assert_eq!(mine["orders"], json!([]), "nothing is saved when details are invalid");
}

#[tokio::test]
async fn guests_look_up_orders_by_number_and_phone() {
    let server = server("orders-lookup");
    place(&server, "device-order-0004", None, "order-ref-0004").await;
    let (status, _, order) = call(&server, "POST", "/api/orders/lookup", None, Some(json!({"number": "cu-000001", "phone": "+254 712 345678"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order["number"], "CU-000001");
    let (status, _, _) = call(&server, "POST", "/api/orders/lookup", None, Some(json!({"number": "CU-000001", "phone": "0799 999 999"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shoppers_cancel_only_while_placed_and_only_their_own() {
    let server = server("orders-cancel");
    place(&server, "device-order-0005", None, "order-ref-0005").await;
    place(&server, "device-order-0005", None, "order-ref-0006").await;
    let (status, _, _) = call(&server, "POST", "/api/orders/CU-000001/cancel", None, Some(json!({"shopper": "device-order-9999"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "someone else's order");
    let (status, _, order) = call(&server, "POST", "/api/orders/CU-000001/cancel", None, Some(json!({"shopper": "device-order-0005"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order["status"], "cancelled");
    let admin = login(&server, "admin@example.com", "admin-password").await;
    call(&server, "PUT", "/api/admin/orders/2", Some(&admin), Some(json!({"status": "confirmed"}))).await;
    let (status, _, _) = call(&server, "POST", "/api/orders/CU-000002/cancel", None, Some(json!({"shopper": "device-order-0005"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn admins_move_orders_through_each_status() {
    let server = server("orders-admin");
    place(&server, "device-order-0007", None, "order-ref-0007").await;
    let (status, _, _) = call(&server, "GET", "/api/admin/orders", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let admin = login(&server, "admin@example.com", "admin-password").await;
    let (_, _, list) = call(&server, "GET", "/api/admin/orders?status=placed", Some(&admin), None).await;
    assert_eq!(list["counts"]["new"], 1);
    assert_eq!(list["orders"][0]["customer"]["phone"], "0712 345 678");
    // Skipping a step is refused.
    let (status, _, _) = call(&server, "PUT", "/api/admin/orders/1", Some(&admin), Some(json!({"status": "delivered"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for next in ["confirmed", "preparing", "out_for_delivery", "delivered"] {
        let (status, _, order) = call(&server, "PUT", "/api/admin/orders/1", Some(&admin), Some(json!({"status": next, "note": "ok"}))).await;
        assert_eq!(status, StatusCode::OK, "{next}");
        assert_eq!(order["status"], next);
    }
    let (status, _, _) = call(&server, "PUT", "/api/admin/orders/1", Some(&admin), Some(json!({"status": "cancelled"}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "delivered orders are final");
    let (_, _, order) = call(&server, "GET", "/api/admin/orders/1", Some(&admin), None).await;
    assert_eq!(order["events"].as_array().expect("events").len(), 5);
    assert_eq!(order["events"][4]["actor"], "admin:admin@example.com");
    let (_, _, found) = call(&server, "GET", "/api/admin/orders?q=0712345678", Some(&admin), None).await;
    assert_eq!(found["orders"].as_array().expect("orders").len(), 1, "search by phone");
    let (_, _, filtered) = call(&server, "GET", "/api/admin/orders?shop=999", Some(&admin), None).await;
    assert_eq!(filtered["orders"], json!([]));
}

#[tokio::test]
async fn signed_in_orders_follow_the_account() {
    let server = server("orders-account");
    place(&server, "device-order-0008", None, "order-ref-0008").await;
    let (_, cookie, _) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Baraka", "email": "b@example.com", "password": "baraka-pass", "shopper": "device-order-0008"}))).await;
    let cookie = cookie.expect("cookie");
    place(&server, "device-order-0009", Some(&cookie), "order-ref-0009").await;
    let (_, _, mine) = call(&server, "GET", "/api/orders/mine/device-order-0009", Some(&cookie), None).await;
    assert_eq!(mine["orders"].as_array().expect("orders").len(), 2, "device order moved into the account, new one added");
}

#[test]
fn old_demo_orders_are_moved_into_tracking() {
    let dir = std::env::temp_dir().join(format!("customize-test-{}-orders-import", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let legacy = dir.join("shoppers.json");
    std::fs::write(&legacy, r#"{"legacy-shopper-02":{"previews":{},"saved":[],"orders":[{"id":"old-order-0001","product_id":"tulips","amount":3100}]}}"#).expect("write");
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("open");
    let (status, total, item): (String, i64, String) = conn
        .query_row("SELECT o.status, o.total, i.name FROM orders o JOIN order_items i ON i.order_id = o.id", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("migrated order");
    assert_eq!((status.as_str(), total, item.as_str()), ("placed", 3100, "Apricot Tulips"));
    drop(conn);
    // Opening again does not duplicate it.
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("reopen");
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM orders", [], |r| r.get(0)).expect("count");
    assert_eq!(count, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/* ---------- PostgreSQL ---------- */

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn two_servers_share_one_postgres_database() {
    let one = server("shared");
    let two = Server { router: Server::router(&one.dir, one.postgres.as_deref()), dir: one.dir.clone(), postgres: one.postgres.clone() };
    let device = "postgres-device-0001";
    let (status, cookie, _) = call(&one, "POST", "/api/auth/signup", None,
        Some(json!({"name":"Amani","email":"PG@Example.com","password":"postgres-test-password","shopper":device}))).await;
    assert_eq!(status, StatusCode::CREATED);
    let cookie = cookie.unwrap();
    place(&one, device, Some(&cookie), "postgres-order-0001").await;
    let (_, _, mine) = call(&two, "GET", &format!("/api/orders/mine/{device}"), Some(&cookie), None).await;
    assert_eq!(mine["orders"].as_array().unwrap().len(), 1);
    call(&two, "POST", "/api/auth/logout", Some(&cookie), None).await;
    let (_, _, me) = call(&one, "GET", "/api/auth/me", Some(&cookie), None).await;
    assert!(me["user"].is_null());
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn the_connection_to_postgres_comes_back_after_a_break() {
    let server = server("break");
    for _ in 0..3 {
        let (status, _, _) = call(&server, "GET", "/api/catalog/break-device-0001", None, None).await;
        assert_eq!(status, StatusCode::OK);
        server.database().get().unwrap().execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid()", [],
        ).unwrap();
        // The very next request already works, and changes are stored again.
        let (status, _, view) = call(&server, "POST", "/api/activity/break-device-0001", None,
            Some(json!({"kind":"save","product_id":"fern","saved":true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["saved"], json!(["fern"]));
    }
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn many_requests_at_once_share_the_small_pool() {
    let server = server("crowd");
    let crowd: Vec<_> = (0..40).map(|n| {
        let router = server.router.clone();
        tokio::spawn(async move {
            let request = Request::builder().uri(format!("/api/catalog/crowd-device-{n:04}")).body(Body::empty()).unwrap();
            router.oneshot(request).await.unwrap().status()
        })
    }).collect();
    for answer in crowd {
        assert_eq!(answer.await.unwrap(), StatusCode::OK);
    }
}
