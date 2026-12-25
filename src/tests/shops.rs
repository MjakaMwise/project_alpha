// Shops, their products and settings, and who may touch them.
use super::*;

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

    let (_, _, view) = call(&server, "GET", "/api/catalog", None, None).await;
    assert!(catalog_ids(&view).contains(&"kentia_palm".to_string()));
    assert!(catalog_ids(&view).contains(&"orchid".to_string()));

    let (status, _, edited) = call(&server, "PUT", "/api/admin/products/kentia_palm", Some(&admin), Some(json!({"name": "Kentia Palm", "type": "Plants", "price": 4900, "height_cm": 80, "image": "assets/parlor_palm.webp"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited["price"], 4900);

    // A shopper can save and order the new product.
    let (status, _, _) = call(&server, "POST", "/api/activity", None, Some(json!({"kind": "save", "product_id": "kentia_palm", "saved": true}))).await;
    assert_eq!(status, StatusCode::OK);

    // Suspending hides the shop's products.
    let (status, _, _) = call(&server, "PUT", &format!("/api/admin/shops/{shop_id}"), Some(&admin), Some(json!({"name": "Nairobi Greens", "slug": "nairobi-greens", "owner_id": owner_id, "status": "suspended"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, view) = call(&server, "GET", "/api/catalog", None, None).await;
    assert!(!catalog_ids(&view).contains(&"kentia_palm".to_string()));

    let (status, _, _) = call(&server, "DELETE", "/api/admin/products/kentia_palm", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&server, "DELETE", &format!("/api/admin/shops/{shop_id}"), Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&server, "DELETE", &format!("/api/admin/shops/{shop_id}"), Some(&admin), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shop_owners_see_and_change_only_their_own_shop() {
    let server = server("owners");
    let mut admin = Browser::admin(&server).await;
    let mut owner = Browser::new(&server);
    owner.sign_up("owner@example.com").await;
    let owner_id = owner.get("/api/auth/me").await["user"]["id"].as_i64().unwrap();
    for path in ["/api/admin/shops", "/api/admin/orders", "/api/admin/shops/1/products"] {
        assert_eq!(owner.send("GET", path, None).await.0, StatusCode::FORBIDDEN, "a shopper: {path}");
    }
    // Making someone the owner of a shop gives them the role.
    let greens = second_shop(&mut admin, Some(owner_id)).await;
    assert_eq!(owner.get("/api/auth/me").await["user"]["role"], "shop_owner");
    let mut guest = Browser::new(&server);
    guest.order("order-ref-0001", &[("orchid", 1), ("kentia_palm", 1)], json!({})).await;

    let shops = owner.get("/api/admin/shops").await;
    assert_eq!(shops["shops"].as_array().unwrap().iter().map(|shop| shop["id"].clone()).collect::<Vec<_>>(), [greens]);
    let orders = owner.get("/api/admin/orders").await;
    assert_eq!(orders["orders"].as_array().unwrap().iter().map(|order| order["number"].clone()).collect::<Vec<_>>(), ["CU-000002"]);
    assert_eq!((orders["counts"]["total"].as_i64(), orders["counts"]["new"].as_i64()), (Some(1), Some(1)));
    assert_eq!(owner.get("/api/admin/orders?shop=1").await["orders"], json!([]));
    assert_eq!(owner.get("/api/admin/orders?q=CU-000001").await["orders"], json!([]));

    // Their own shop: products, orders and payment.
    let palm = json!({"name": "Kentia Palm", "type": "Plants", "price": 5600, "height_cm": 85, "stock": 7, "image": "assets/orchid.webp"});
    assert_eq!(owner.put("/api/admin/products/kentia_palm", palm).await["stock"], 7);
    let (status, _) = owner.post(&format!("/api/admin/shops/{greens}/products"), json!({"name": "Snake Plant", "type": "Plants", "price": 1200, "height_cm": 40, "image": "assets/orchid.webp"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let order = owner.put("/api/admin/orders/2", json!({"status": "confirmed"})).await;
    assert_eq!(order["events"][1]["actor"], "shop:owner@example.com");
    owner.put("/api/admin/orders/2/payment", json!({"status": "paid"})).await;
    owner.put(&format!("/api/admin/shops/{greens}/payment"), json!({"on_delivery": true, "delivery_fee": 200})).await;
    assert_eq!(owner.send("DELETE", "/api/admin/products/snake_plant", None).await.0, StatusCode::OK);

    // What belongs to someone else does not exist for them.
    let orchid = json!({"name": "Mine now", "type": "Plants", "price": 1, "height_cm": 48});
    for (method, path, body) in [
        ("GET", "/api/admin/shops/1/products", None),
        ("POST", "/api/admin/shops/1/products", Some(orchid.clone())),
        ("PUT", "/api/admin/products/orchid", Some(orchid)),
        ("DELETE", "/api/admin/products/orchid", None),
        ("PUT", "/api/admin/shops/1/payment", Some(json!({"mpesa_kind": "till", "mpesa_number": "999999", "on_delivery": false}))),
        ("GET", "/api/admin/orders/1", None),
        ("PUT", "/api/admin/orders/1", Some(json!({"status": "confirmed"}))),
        ("PUT", "/api/admin/orders/1/payment", Some(json!({"status": "paid"}))),
    ] {
        assert_eq!(owner.send(method, path, body).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }
    // Shops, accounts and roles stay with the admins.
    let itself = format!("/api/admin/shops/{greens}");
    for (method, path, body) in [
        ("POST", "/api/admin/shops", Some(json!({"name": "Another"}))),
        ("PUT", itself.as_str(), Some(json!({"name": "Renamed", "owner_id": owner_id}))),
        ("DELETE", itself.as_str(), None),
        ("GET", "/api/admin/users", None),
        ("PUT", "/api/admin/users/2", Some(json!({"role": "admin"}))),
    ] {
        assert_eq!(owner.send(method, path, body).await.0, StatusCode::FORBIDDEN, "{method} {path}");
    }
    let untouched = admin.get("/api/admin/orders/1").await;
    assert_eq!((untouched["status"].as_str(), untouched["payment"]["status"].as_str()), (Some("placed"), Some("unpaid")));
    assert_eq!(guest.get("/api/catalog").await["products"].as_array().unwrap().iter().filter(|p| p["name"] == "Mine now").count(), 0);

    // Taking the shop or the role away ends it at once.
    admin.put(&format!("/api/admin/shops/{greens}"), json!({"name": "Nairobi Greens", "owner_id": 1})).await;
    assert_eq!(owner.get("/api/admin/orders").await["orders"], json!([]));
    assert_eq!(owner.send("GET", "/api/admin/orders/2", None).await.0, StatusCode::NOT_FOUND);
    admin.put(&format!("/api/admin/shops/{greens}"), json!({"name": "Nairobi Greens", "owner_id": owner_id})).await;
    admin.put(&format!("/api/admin/users/{owner_id}"), json!({"role": "shopper"})).await;
    assert_eq!(owner.send("GET", "/api/admin/orders", None).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_edited_stock_never_overwrites_a_sale() {
    let server = server("stock-edit");
    let mut admin = Browser::admin(&server).await;
    let with = |extra: Value| {
        let mut product = json!({"name": "White Orchid", "type": "Plants", "price": 4200, "height_cm": 48});
        for (name, value) in extra.as_object().unwrap() {
            product[name] = value.clone();
        }
        product
    };
    admin.put("/api/admin/products/orchid", with(json!({"stock": 5, "stock_was": null}))).await;
    // The form is open while a customer buys two.
    Browser::new(&server).place("order-ref-0001").await;
    let (status, body) = admin.send("PUT", "/api/admin/products/orchid", Some(with(json!({"stock": 6, "stock_was": 5, "price": 1})))).await;
    assert_eq!((status, body["stock"].as_i64()), (StatusCode::CONFLICT, Some(3)));
    let product = admin.put("/api/admin/products/orchid", with(json!({}))).await;
    assert_eq!((product["stock"].as_i64(), product["price"].as_i64()), (Some(3), Some(4200)), "nothing of the refused form was saved, and a form without stock leaves it alone");
    assert_eq!(admin.put("/api/admin/products/orchid", with(json!({"stock": 9, "stock_was": 3}))).await["stock"], 9);
    assert!(admin.put("/api/admin/products/orchid", with(json!({"stock": null}))).await.get("stock").is_none(), "no longer counted");
    let (status, _) = admin.send("PUT", "/api/admin/products/orchid", Some(with(json!({"stock": 1_000_001})))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn payment_settings_must_be_usable() {
    let server = server("payment-settings");
    let mut admin = Browser::admin(&server).await;
    for wrong in [
        json!({"on_delivery": false}),
        json!({"mpesa_kind": "till", "mpesa_number": "", "on_delivery": true}),
        json!({"mpesa_kind": "till", "mpesa_number": "07-12", "on_delivery": true}),
        json!({"mpesa_kind": "card", "mpesa_number": "123456", "on_delivery": true}),
        json!({"on_delivery": true, "delivery_fee": 1_000_001}),
    ] {
        let (status, body) = admin.send("PUT", "/api/admin/shops/1/payment", Some(wrong.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(body["error"].is_string());
    }
    let shop = admin.put("/api/admin/shops/1/payment", json!({"mpesa_kind": "paybill", "mpesa_number": "400 200", "mpesa_account": " PLANTS ", "on_delivery": false, "delivery_fee": 0})).await;
    assert_eq!(shop["payment"], json!({"mpesa": {"kind": "paybill", "number": "400200", "account": "PLANTS", "name": ""}, "on_delivery": false}));
    assert_eq!(shop["delivery_fee"], 0);
    let shop = admin.put("/api/admin/shops/1/payment", json!({"on_delivery": true})).await;
    assert_eq!((&shop["payment"]["mpesa"], &shop["delivery_fee"]), (&Value::Null, &Value::Null));
}

#[tokio::test]
async fn deleting_never_takes_an_open_order_or_an_old_name_with_it() {
    let server = server("shop-delete");
    let mut admin = Browser::admin(&server).await;
    let greens = second_shop(&mut admin, None).await;
    let shop = format!("/api/admin/shops/{greens}");
    let mut guest = Browser::new(&server);
    guest.order("order-ref-0001", &[("kentia_palm", 1)], json!({})).await;
    let (status, body) = admin.send("DELETE", &shop, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // A product may go; its order keeps name and price, and a new product gets an id of its own.
    assert_eq!(admin.send("DELETE", "/api/admin/products/kentia_palm", None).await.0, StatusCode::OK);
    let (_, product) = admin.post(&format!("{shop}/products"), json!({"name": "Kentia Palm", "type": "Plants", "price": 9000, "height_cm": 90, "stock": 1, "image": "assets/orchid.webp"})).await;
    assert_eq!(product["id"], "kentia_palm_2");
    assert_eq!(guest.orders().await[0]["items"][0]["price"], 5400);
    guest.send("POST", "/api/orders/1/cancel", None).await;
    assert_eq!(stock(&server, "kentia_palm_2"), Some(1));
    assert_eq!(admin.send("DELETE", &shop, None).await.0, StatusCode::OK);
    let order = guest.orders().await.remove(0);
    assert_eq!((order["shop"].is_null(), order["items"][0]["shop_name"].as_str()), (true, Some("Nairobi Greens")));
    assert_eq!(admin.send("DELETE", &shop, None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_product_always_has_a_picture() {
    let server = server("picture");
    let mut admin = Browser::admin(&server).await;
    let mut product = json!({"name": "Snake Plant", "type": "Plants", "price": 1200, "height_cm": 40});
    let (status, body) = admin.post("/api/admin/shops/1/products", product.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    product["image"] = json!("assets/orchid.webp");
    let (status, _) = admin.post("/api/admin/shops/1/products", product.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    product["image"] = Value::Null;
    let (status, _) = admin.send("PUT", "/api/admin/products/snake_plant", Some(product.clone())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a picture can be replaced, not removed");
    // The first catalog brings its pictures as files.
    admin.put("/api/admin/products/fern", product).await;
}
