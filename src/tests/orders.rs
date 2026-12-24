// Orders from checkout to delivery.
use super::*;

#[tokio::test]
async fn checkout_creates_a_tracked_order() {
    let server = server("orders-create");
    let mut guest = Browser::new(&server);
    let (status, _) = guest.place("order-ref-0001").await;
    assert_eq!(status, StatusCode::OK);
    // Repeating the same checkout does not create a second order.
    guest.place("order-ref-0001").await;
    let orders = guest.orders().await;
    assert_eq!(orders.len(), 1);
    let order = &orders[0];
    assert_eq!(order["number"], "CU-000001");
    assert_eq!(order["status"], "placed");
    assert_eq!(order["total"], 4200 * 2 + 2800);
    assert_eq!(order["customer"]["address"], "Westlands, Nairobi");
    assert_eq!(order["items"][0]["shop_name"], "CASINI");
    assert_eq!(order["events"][0]["status"], "placed");
}

#[tokio::test]
async fn checkout_rejects_bad_delivery_details() {
    let server = server("orders-bad");
    let mut guest = Browser::new(&server);
    for (field, value) in [("name", ""), ("phone", "12"), ("address", "")] {
        let mut details = delivery();
        details[field] = json!(value);
        let (status, _) = guest.post("/api/activity", json!({
            "kind": "cart_order", "order_id": "order-ref-0003", "items": [{"product_id": "fern", "quantity": 1}], "delivery": details
        })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
    }
    assert!(guest.orders().await.is_empty(), "nothing is saved when details are invalid");
}

#[tokio::test]
async fn guests_look_up_orders_by_number_and_phone() {
    let server = server("orders-lookup");
    Browser::new(&server).place("order-ref-0004").await;
    let (status, _, order) = call(&server, "POST", "/api/orders/lookup", None, Some(json!({"number": "cu-000001", "phone": "+254 712 345678"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order["number"], "CU-000001");
    let (status, _, _) = call(&server, "POST", "/api/orders/lookup", None, Some(json!({"number": "CU-000001", "phone": "0799 999 999"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn shoppers_cancel_only_while_placed_and_only_their_own() {
    let server = server("orders-cancel");
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0005").await;
    guest.place("order-ref-0006").await;
    let (status, _) = Browser::new(&server).send("POST", "/api/orders/CU-000001/cancel", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "someone else's order");
    let (status, order) = guest.send("POST", "/api/orders/CU-000001/cancel", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(order["status"], "cancelled");
    let admin = login(&server, "admin@example.com", "admin-password").await;
    call(&server, "PUT", "/api/admin/orders/2", Some(&admin), Some(json!({"status": "confirmed"}))).await;
    let (status, _) = guest.send("POST", "/api/orders/CU-000002/cancel", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn admins_move_orders_through_each_status() {
    let server = server("orders-admin");
    Browser::new(&server).place("order-ref-0007").await;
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
async fn guessing_the_phone_of_an_order_is_limited_however_the_number_is_written() {
    let server = server("lookup-limit");
    Browser::new(&server).place("order-ref-0001").await;
    let lookup = async |number: &str, phone: &str| call(&server, "POST", "/api/orders/lookup", None, Some(json!({"number": number, "phone": phone}))).await.0;
    assert_eq!(lookup("1", "0712345678").await, StatusCode::OK);
    for number in ["CU-000001", "cu-1", "1", " CU1 ", "0001"] {
        assert_eq!(lookup(number, "0799999999").await, StatusCode::NOT_FOUND, "{number}");
    }
    assert_eq!(lookup("CU-01", "0712345678").await, StatusCode::TOO_MANY_REQUESTS);
}
