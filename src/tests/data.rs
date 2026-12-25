// Data from earlier versions, and PostgreSQL.
use super::*;

#[test]
fn old_shoppers_json_is_imported_once() {
    let dir = empty_dir("import");
    std::fs::create_dir_all(&dir).expect("dir");
    let legacy = dir.join("shoppers.json");
    std::fs::write(&legacy, r#"{"legacy-shopper-01":{"previews":{},"saved":["calla"],"orders":[]}}"#).expect("write");
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("open");
    assert!(store::load_shopper(&conn, "legacy-shopper-01").expect("load").saved.contains("calla"));
    assert!(!legacy.exists(), "old file is renamed after import");
    assert!(dir.join("shoppers.json.migrated").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn old_demo_orders_are_moved_into_tracking() {
    let dir = empty_dir("orders-import");
    std::fs::create_dir_all(&dir).expect("dir");
    let legacy = dir.join("shoppers.json");
    std::fs::write(&legacy, r#"{"legacy-shopper-02":{"previews":{},"saved":[],"orders":[{"id":"old-order-0001","product_id":"tulips","amount":3100}]}}"#).expect("write");
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("open");
    let (status, total, item): (String, i64, String) = conn
        .query_row("SELECT o.status, o.total, i.name FROM orders o JOIN order_items i ON i.order_id = o.id", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("migrated order");
    assert_eq!((status.as_str(), total, item.as_str()), ("placed", 3100, "Apricot Tulips"));
    let shop: Option<i64> = conn.query_row("SELECT shop_id FROM orders", [], |r| r.get(0)).expect("shop");
    assert_eq!(shop, Some(1), "it belongs to the shop that sells tulips");
    drop(conn);
    // Opening again does not duplicate it.
    let conn = store::open(&dir.join("customize.db"), &legacy).expect("reopen");
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM orders", [], |r| r.get(0)).expect("count");
    assert_eq!(count, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Accounts, two shops and orders as the first version stored them.
fn first_version_rows() -> String {
    let hash = auth::hash_password("green-leaves");
    format!(
        "INSERT INTO users (name, email, password_hash, role, created_at) VALUES
           ('Admin', 'admin@example.com', '{hash}', 'admin', 1), ('Amani', 'amani@example.com', '{hash}', 'shop_owner', 1);
         INSERT INTO shops (name, slug, owner_id, created_at) VALUES ('CASINI', 'casini', NULL, 1), ('Nairobi Greens', 'nairobi-greens', 2, 1);
         INSERT INTO products (id, shop_id, position, name, type, vessel, description, price, height_cm, size, light, tags, scale) VALUES
           ('orchid', 1, 0, 'White Orchid', 'Plants', '', '', 4200, 48, '48 cm tall', '', '[]', 0.35),
           ('kentia_palm', 2, 0, 'Kentia Palm', 'Plants', '', '', 5400, 80, '80 cm tall', '', '[]', 0.3);
         INSERT INTO meta (key, value) VALUES ('seeded', '1'), ('shoppers_migrated', '1'), ('orders_migrated', '1');
         INSERT INTO shoppers (id, data) VALUES ('user-2', '{{\"previews\":{{}},\"saved\":[\"orchid\"],\"orders\":[]}}');
         INSERT INTO orders (ref, shopper_key, user_id, customer_name, phone, total, status, created_at, updated_at) VALUES
           ('ref-of-an-account', 'user-2', 2, 'Amani', '0712345678', 4200, 'placed', 5, 5),
           ('ref-with-odd-name', 'user-00000002', 2, 'Somebody', '0799999999', 4200, 'placed', 6, 6),
           ('ref-of-both-shops', 'device-0000001', NULL, 'Guest', '0733333333', 9600, 'placed', 7, 7),
           ('ref-of-greens-only', 'device-0000001', NULL, 'Guest', '0733333333', 5400, 'confirmed', 8, 8);
         INSERT INTO order_items (order_id, product_id, name, shop_id, shop_name, price, quantity) VALUES
           (1, 'orchid', 'White Orchid', 1, 'CASINI', 4200, 1), (2, 'orchid', 'White Orchid', 1, 'CASINI', 4200, 1),
           (3, 'orchid', 'White Orchid', 1, 'CASINI', 4200, 1), (3, 'kentia_palm', 'Kentia Palm', 2, 'Nairobi Greens', 5400, 1),
           (4, 'kentia_palm', 'Kentia Palm', 2, 'Nairobi Greens', 5400, 1);
         INSERT INTO order_events (order_id, status, actor, at) VALUES (1, 'placed', 'customer', 5), (2, 'placed', 'customer', 6), (3, 'placed', 'customer', 7),
           (4, 'placed', 'customer', 8), (4, 'confirmed', 'admin:admin@example.com', 9);"
    )
}

#[tokio::test]
async fn data_of_the_first_version_keeps_working() {
    let dir = empty_dir("upgrade");
    std::fs::create_dir_all(&dir).unwrap();
    let postgres = std::env::var("CUSTOMIZE_TEST_DATABASE_URL").ok().map(|url| {
        let [first, rest @ ..] = &migrations()[..] else { panic!("migrations") };
        let url = fresh_postgres(&url, "upgrade");
        let db = Database::postgres(&url).unwrap();
        let conn = db.get().unwrap();
        conn.execute_batch(first).unwrap();
        conn.execute_batch(&first_version_rows()).unwrap();
        assert!(router(Server::settings(&dir, Some(&url))).is_err(), "the server says which files are missing instead of half working");
        // Applying a file twice changes nothing.
        for migration in rest.iter().chain(rest) {
            conn.execute_batch(migration).unwrap();
        }
        url
    });
    if postgres.is_none() {
        let conn = Connection::open(&dir.join("customize.db")).unwrap();
        conn.execute_batch(store::SCHEMA).unwrap();
        conn.execute_batch(&first_version_rows()).unwrap();
    }
    let server = Server::open(dir, postgres);
    let _started_again = server.twin();

    let mut owner = Browser::new(&server);
    owner.log_in("amani@example.com", "green-leaves").await;
    let own = owner.orders().await;
    assert_eq!(own.len(), 1, "an account has the orders of its own record");
    assert_eq!((own[0]["checkout"].as_str(), own[0]["payment"]["status"].as_str(), own[0]["total"].as_i64()), (Some("ref-of-an-account"), Some(""), Some(4200)));
    assert_eq!(owner.get("/api/catalog").await["saved"], json!(["orchid"]));
    assert!(owner.get("/api/catalog").await["products"][0].get("stock").is_none(), "nothing is counted until the shop enters a number");

    let mut admin = Browser::new(&server);
    admin.log_in("admin@example.com", "green-leaves").await;
    let all = admin.get("/api/admin/orders").await;
    let shops: Vec<Value> = all["orders"].as_array().unwrap().iter().rev().map(|order| order["shop"]["id"].clone()).collect();
    assert_eq!(shops, [json!(1), json!(1), Value::Null, json!(2)]);
    let owned = owner.get("/api/admin/orders").await;
    assert_eq!(owned["orders"].as_array().unwrap().iter().map(|order| order["id"].clone()).collect::<Vec<_>>(), [4]);
    // Earlier orders move on like new ones, and new ones can be placed.
    owner.put("/api/admin/orders/4", json!({"status": "preparing"})).await;
    let (status, view) = owner.order("order-ref-0001", &[("orchid", 1)], json!({})).await;
    assert_eq!((status, view["placed"][0]["number"].as_str()), (StatusCode::OK, Some("CU-000005")));
}

#[test]
fn an_upgrade_happens_completely_or_not_at_all() {
    let dir = empty_dir("half-upgrade");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("customize.db");
    let conn = Connection::open(&file).unwrap();
    conn.execute_batch(store::SCHEMA).unwrap();
    conn.execute_batch(&first_version_rows()).unwrap();
    // Something is in the way of the last step.
    conn.execute_batch("CREATE TABLE password_resets (other TEXT)").unwrap();
    assert!(store::open(&file, &dir.join("shoppers.json")).is_err());
    assert!(conn.query_row("SELECT stock FROM products", [], |_| Ok(())).is_err(), "nothing was changed");
    conn.execute_batch("DROP TABLE password_resets").unwrap();
    let conn = store::open(&file, &dir.join("shoppers.json")).expect("upgrade");
    let orders: i64 = conn.query_row("SELECT COUNT(*) FROM orders WHERE checkout = ref", [], |r| r.get(0)).unwrap();
    assert_eq!(orders, 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_backup_made_while_the_shop_runs_can_be_opened_again() {
    let dir = empty_dir("backup");
    let server = Server::open(dir, None);
    let mut admin = Browser::admin(&server).await;
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0001").await;
    std::fs::create_dir_all(server.dir.join("uploads")).unwrap();
    std::fs::write(server.dir.join("uploads/plant.png"), b"picture").unwrap();
    let copy = empty_dir("backup-copy");
    crate::backup(Server::settings(&server.dir, None), &copy).expect("backup");
    assert!(crate::backup(Server::settings(&server.dir, None), &copy).is_err(), "an earlier backup is never written over");
    // What happens afterwards is not in the copy.
    guest.place("order-ref-0002").await;
    admin.put("/api/admin/products/orchid", json!({"name": "White Orchid", "type": "Plants", "price": 1, "height_cm": 48})).await;

    let restored = Server::open(copy, None);
    guest.router = restored.router.clone();
    assert_eq!(guest.orders().await.len(), 1, "the browser is still known");
    let (_, view) = guest.order("order-ref-0003", &[("orchid", 1)], json!({})).await;
    assert_eq!((view["placed"][0]["number"].as_str(), view["placed"][0]["total"].as_i64()), (Some("CU-000002"), Some(4200)));
    assert_eq!(std::fs::read(restored.dir.join("uploads/plant.png")).unwrap(), b"picture");
}

/* ---------- PostgreSQL ---------- */

#[cfg(not(target_os = "android"))]
#[tokio::test]
async fn a_server_without_its_postgres_database_says_so_and_does_not_start() {
    let other = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let port = other.local_addr().expect("address").port();
    // Something answers there, but it is no database.
    std::thread::spawn(move || drop(other.accept()));
    let settings = Server::settings(&empty_dir("no-postgres"), Some(&format!("postgres://shop:top-secret@127.0.0.1:{port}/shop")));
    let cause = router(settings).err().expect("no start").to_string();
    assert!(cause.contains("CUSTOMIZE_DATABASE_URL"), "{cause}");
    assert!(!cause.contains("top-secret"), "{cause}");
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn two_servers_share_one_postgres_database() {
    let one = server("shared");
    let mut shopper = Browser::new(&one);
    shopper.place("postgres-order-0001").await;
    shopper.router = one.twin();
    assert_eq!(shopper.orders().await.len(), 1, "the other server knows this guest");
    shopper.sign_up("PG@Example.com").await;
    shopper.router = one.router.clone();
    assert_eq!(shopper.orders().await.len(), 1);
    assert_eq!(shopper.get("/api/auth/me").await["user"]["email"], "pg@example.com");
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn the_connection_to_postgres_comes_back_after_a_break() {
    let server = server("break");
    for _ in 0..3 {
        let (status, _, _) = call(&server, "GET", "/api/catalog", None, None).await;
        assert_eq!(status, StatusCode::OK);
        server.database().get().unwrap().execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid()", [],
        ).unwrap();
        // The very next request already works, and changes are stored again.
        let (status, _, view) = call(&server, "POST", "/api/activity", None,
            Some(json!({"kind":"save","product_id":"fern","saved":true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["saved"], json!(["fern"]));
    }
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn many_requests_at_once_share_the_small_pool() {
    let server = server("crowd");
    let crowd: Vec<_> = (0..40).map(|_| {
        let router = server.router.clone();
        tokio::spawn(async move {
            let request = Request::builder().uri("/api/catalog").body(Body::empty()).unwrap();
            router.oneshot(request).await.unwrap().status()
        })
    }).collect();
    for answer in crowd {
        assert_eq!(answer.await.unwrap(), StatusCode::OK);
    }
}

#[tokio::test]
#[ignore = "needs CUSTOMIZE_TEST_DATABASE_URL"]
async fn the_import_tool_moves_a_shop_to_postgres() {
    let postgres = postgres_database(&std::env::var("CUSTOMIZE_TEST_DATABASE_URL").unwrap(), "import");
    let before = Server::open(empty_dir("import-tool"), None);
    let mut admin = Browser::admin(&before).await;
    second_shop(&mut admin, None).await;
    set_stock(&before, "orchid", 5);
    let mut guest = Browser::new(&before);
    guest.place("order-ref-0001").await;
    let mut amani = Browser::new(&before);
    amani.sign_up("amani@example.com").await;
    let details = json!({"name": "Wanjikũ O'Brien \\ 'test'", "phone": "0712 345 678", "address": "Line one\nLine two; DROP TABLE orders; --"});
    amani.order("order-ref-0002", &[("kentia_palm", 2)], json!({"delivery": details})).await;

    let import = |url: &str| {
        let done = std::process::Command::new("python3")
            .arg("scripts/import_sqlite.py")
            .arg("--source")
            .arg(before.dir.join("customize.db"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("CUSTOMIZE_DATABASE_URL", url)
            .output()
            .expect("python3");
        (done.status.success(), String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr))
    };
    let (ok, text) = import(&postgres);
    assert!(ok, "{text}");
    let (ok, text) = import(&postgres);
    assert!(!ok && text.contains("must be empty"), "{text}");
    let (_, machine) = postgres.split_once('@').expect("an address with a user");
    let (ok, text) = import(&format!("postgres://nobody:wrong@{machine}"));
    assert!(!ok && text.contains("Nothing was imported"), "{text}");

    // The same people go on in the same shop, without logging in again.
    let after = Server::open(empty_dir("import-tool-after"), Some(postgres));
    let old = [guest.orders().await, amani.orders().await];
    for browser in [&mut guest, &mut amani, &mut admin] {
        browser.router = after.router.clone();
    }
    assert_eq!([guest.orders().await, amani.orders().await], old);
    assert_eq!(stock(&after, "orchid"), Some(3));
    let (_, view) = guest.place("order-ref-0003").await;
    assert_eq!(view["placed"][0]["number"], "CU-000003", "the numbers go on");
    let (status, _) = admin.post("/api/admin/shops", json!({"name": "A third shop"})).await;
    assert_eq!(status, StatusCode::CREATED);
}
