// Data from earlier versions, and PostgreSQL.
use super::*;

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
