// Shops and their products, as admins manage them.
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

    let (status, _, edited) = call(&server, "PUT", "/api/admin/products/kentia_palm", Some(&admin), Some(json!({"name": "Kentia Palm", "type": "Plants", "price": 4900, "height_cm": 80}))).await;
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
