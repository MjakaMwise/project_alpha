// Who is asking: guests, accounts, and what a browser can and cannot claim.
use super::*;

#[tokio::test]
async fn a_guest_stays_the_same_guest_and_takes_everything_into_an_account() {
    let server = server("guest");
    let mut guest = Browser::new(&server);
    guest.post("/api/activity", json!({"kind": "save", "product_id": "fern", "saved": true})).await;
    guest.place("order-ref-0001").await;
    assert_eq!(guest.get("/api/catalog").await["saved"], json!(["fern"]));
    assert_eq!(guest.orders().await.len(), 1);
    assert_eq!(Browser::new(&server).get("/api/catalog").await["saved"], json!([]), "someone else sees nothing of it");

    guest.sign_up("b@example.com").await;
    assert_eq!(guest.get("/api/catalog").await["saved"], json!(["fern"]));
    guest.place("order-ref-0002").await;
    assert_eq!(guest.orders().await.len(), 2, "the guest's order moved along, a new one was added");

    // The account shows the same on another device, and the old browser is an empty guest again.
    let mut phone = Browser::new(&server);
    phone.post("/api/auth/login", json!({"email": "b@example.com", "password": "green-leaves"})).await;
    assert_eq!(phone.orders().await.len(), 2);
    guest.send("POST", "/api/auth/logout", None).await;
    assert_eq!(guest.get("/api/catalog").await["saved"], json!([]));
    assert!(guest.orders().await.is_empty());
}

#[tokio::test]
async fn nobody_can_order_for_or_look_into_someone_else() {
    let server = server("identity");
    let mut owner = Browser::new(&server);
    owner.sign_up("amani@example.com").await;
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0001").await;
    let signed = guest.cookies["customize_guest"].clone();
    let (id, signature) = signed.split_once('.').expect("signed id");
    let other_id = format!("{}{}", if id.starts_with('0') { '1' } else { '0' }, &id[1..]);

    for made_up in [
        "user-2".to_string(),
        "user-00000002".into(),
        "guest-1".into(),
        ".".into(),
        String::new(),
        id.to_string(),
        format!("{id}."),
        format!("{id}.{}", &signature[..62]),
        format!("{id}.{signature}00"),
        format!("{id}.zz{}", &signature[2..]),
        format!("{other_id}.{signature}"),
        format!("user-2.{signature}"),
    ] {
        let mut stranger = Browser::new(&server);
        stranger.cookies.insert("customize_guest".into(), made_up.clone());
        assert!(stranger.orders().await.is_empty(), "{made_up}");
        assert_ne!(stranger.cookies["customize_guest"], made_up, "the server hands out its own id");
        let (status, _) = stranger.place("order-ref-0002").await;
        assert_eq!(status, StatusCode::OK, "{made_up}");
        assert_eq!(stranger.orders().await.len(), 1);
    }
    // An id in the address or in the body means nothing.
    for path in ["/api/activity/user-00000002", "/api/catalog/user-00000002", "/api/orders/mine/user-00000002"] {
        let (status, _, _) = call(&server, "POST", path, None, Some(json!({"kind": "save", "product_id": "fern", "saved": true}))).await;
        assert!(status.is_client_error(), "{path}");
    }
    let mut thief = Browser::new(&server);
    let (status, _) = thief.post("/api/auth/signup", json!({"name": "T", "email": "t@example.com", "password": "green-leaves", "shopper": format!("guest-{id}")})).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(thief.orders().await.is_empty());

    assert!(owner.orders().await.is_empty(), "nothing landed in the account");
    assert_eq!(owner.get("/api/catalog").await["saved"], json!([]));
    assert_eq!(guest.orders().await.len(), 1, "nor with the other guest");
}

#[tokio::test]
async fn an_old_device_record_moves_to_the_visitor_who_knows_it() {
    let server = server("device");
    let device = "3f2b8c1e-1111-4222-8333-444455556666";
    let old = |id: &str, product: &str| {
        let record: Shopper = serde_json::from_value(json!({"previews": {}, "saved": [product], "orders": []})).unwrap();
        store::save_shopper(&server.database().get().unwrap(), id, &record).unwrap();
    };
    old(device, "calla");
    old("user-99999999999999999999999999999999", "orchid");
    let mut guest = Browser::new(&server);
    let (status, _) = guest.post("/api/guest", json!({"device": device})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guest.get("/api/catalog").await["saved"], json!(["calla"]));
    // Once: the next one who sends it gets nothing.
    let mut other = Browser::new(&server);
    other.post("/api/guest", json!({"device": device})).await;
    assert_eq!(other.get("/api/catalog").await["saved"], json!([]));
    // Accounts and guests are not devices.
    for name in ["user-1", "user-99999999999999999999999999999999", "guest-3f2b8c1e111142228333444455556666", ""] {
        let (status, _) = other.post("/api/guest", json!({"device": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
    }
}

#[tokio::test]
async fn cookies_are_marked_secure_over_https() {
    let server = server("secure");
    let login = json!({"email": "admin@example.com", "password": "admin-password"});
    let public = router(Settings {
        public_url: Some("https://shop.example.com".into()),
        ..Server::settings(&server.dir, server.postgres.as_deref())
    })
    .unwrap();
    let (proxied, plain, direct) = ([("x-forwarded-proto", "https")], [("x-forwarded-proto", "http")], []);
    for (router, headers, secure) in [
        (&server.router, &proxied[..], true),
        (&server.router, &plain[..], false),
        (&server.router, &direct[..], false),
        (&public, &direct[..], true),
    ] {
        for (method, path, body) in [("POST", "/api/auth/login", Some(login.clone())), ("POST", "/api/auth/logout", None), ("GET", "/api/catalog", None)] {
            let (status, cookies, _) = exchange(router, method, path, headers, body).await;
            assert_eq!((status, cookies.len()), (StatusCode::OK, 1), "{path}");
            let parts: Vec<&str> = cookies[0].split("; ").collect();
            assert_eq!(parts.contains(&"Secure"), secure, "{path} {headers:?}");
            assert!(parts.contains(&"HttpOnly") && parts.contains(&"SameSite=Lax"), "{path}");
        }
    }
}
