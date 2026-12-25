// Orders from the cart to the doorstep.
use super::*;

async fn all<T: Send + 'static>(work: impl IntoIterator<Item = impl Future<Output = T> + Send + 'static>) -> Vec<T> {
    let running: Vec<_> = work.into_iter().map(tokio::spawn).collect();
    let mut done = Vec::new();
    for task in running {
        done.push(task.await.expect("task"));
    }
    done
}

/* ---------- placing ---------- */

#[tokio::test]
async fn checkout_creates_a_tracked_order() {
    let server = server("orders-create");
    let mut guest = Browser::new(&server);
    let (status, view) = guest.place("order-ref-0001").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["placed"][0]["number"], "CU-000001");
    assert_eq!(view["orders"].as_array().unwrap().len(), 1);
    let orders = guest.orders().await;
    assert_eq!(orders.len(), 1);
    let order = &orders[0];
    assert_eq!(order["number"], "CU-000001");
    assert_eq!(order["status"], "placed");
    assert_eq!(order["total"], 4200 * 2 + 2800);
    assert_eq!(order["shop"]["name"], "CASINI");
    assert_eq!(order["customer"]["address"], "Westlands, Nairobi");
    assert_eq!(order["items"][0]["shop_name"], "CASINI");
    assert_eq!(order["events"][0]["status"], "placed");
    assert_eq!((order["payment"]["method"].as_str(), order["payment"]["status"].as_str()), (Some("on_delivery"), Some("unpaid")));
}

#[tokio::test]
async fn sending_a_checkout_again_does_not_order_twice() {
    let server = server("orders-twice");
    let guest = Browser::new(&server);
    let mut first = guest.clone();
    first.get("/api/catalog").await;
    set_stock(&server, "orchid", 10);
    // A double click, and a phone that repeats after a lost answer.
    let answers = all((0..6).map(|_| {
        let mut again = first.clone();
        async move { again.place("order-ref-0001").await }
    }))
    .await;
    for (status, view) in answers {
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["placed"][0]["number"], "CU-000001");
        assert_eq!(view["orders"].as_array().unwrap().len(), 1);
    }
    assert_eq!(first.orders().await.len(), 1);
    assert_eq!(stock(&server, "orchid"), Some(8));
    let (status, _) = first.order("order-ref-0001", &[("orchid", 3)], json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "the same reference for something else");
    // The same reference from someone else is their own order.
    let (status, _) = Browser::new(&server).order("order-ref-0001", &[("orchid", 3)], json!({})).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_repeated_checkout_never_hides_what_changed_since() {
    let server = server("orders-repeat");
    let mut guest = Browser::new(&server);
    let delivery = |address: &str| json!({ "delivery": { "name": "Amina", "phone": "0712 345 678", "address": address } });
    let (status, _) = guest.order("order-ref-0001", &[("orchid", 1)], delivery("Westlands")).await;
    assert_eq!(status, StatusCode::OK);
    // The answer got lost, and the customer corrects the address before trying again.
    let (status, body) = guest.order("order-ref-0001", &[("orchid", 1)], delivery("Kilimani")).await;
    assert_eq!((status, &body["ordered"]), (StatusCode::CONFLICT, &json!(["CU-000001"])));
    let (status, _) = guest.order("order-ref-0001", &[("orchid", 1)], delivery(" Westlands ")).await;
    assert_eq!(status, StatusCode::OK, "nothing changed");
    // A cancelled order is not an answer to a new one.
    guest.post("/api/orders/CU-000001/cancel", json!({})).await;
    let (status, body) = guest.order("order-ref-0001", &[("orchid", 1)], delivery("Westlands")).await;
    assert_eq!((status, &body["ordered"]), (StatusCode::CONFLICT, &json!(["CU-000001"])));
    assert_eq!(guest.orders().await.len(), 1);
}

#[tokio::test]
async fn a_cart_must_make_sense() {
    let server = server("orders-cart");
    let mut guest = Browser::new(&server);
    let many: Vec<String> = (0..51).map(|n| format!("product_{n}")).collect();
    let many: Vec<(&str, u32)> = many.iter().map(|id| (id.as_str(), 1)).collect();
    for (items, expected) in [
        (&[][..], StatusCode::BAD_REQUEST),
        (&[("fern", 0)][..], StatusCode::BAD_REQUEST),
        (&[("fern", 100)][..], StatusCode::BAD_REQUEST),
        (&[("fern", 60), ("fern", 60)][..], StatusCode::BAD_REQUEST),
        (&many[..], StatusCode::BAD_REQUEST),
        (&[("fern", 1), ("no_such_plant", 1)][..], StatusCode::NOT_FOUND),
    ] {
        let (status, body) = guest.order("order-ref-0001", items, json!({})).await;
        assert_eq!(status, expected, "{items:?} {body}");
        assert!(body["error"].is_string());
    }
    let (status, _) = guest.order("short", &[("fern", 1)], json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(guest.orders().await.is_empty());
    // Repeated lines are one line.
    let (_, view) = guest.order("order-ref-0002", &[("fern", 1), ("orchid", 1), ("fern", 2)], json!({})).await;
    let lines: Vec<(&str, i64)> = view["placed"][0]["items"].as_array().unwrap().iter().map(|i| (i["product_id"].as_str().unwrap(), i["quantity"].as_i64().unwrap())).collect();
    assert_eq!(lines, [("fern", 3), ("orchid", 1)]);
}

#[tokio::test]
async fn checkout_rejects_bad_delivery_details() {
    let server = server("orders-bad");
    let mut guest = Browser::new(&server);
    for (field, value) in [("name", ""), ("phone", "12"), ("address", "")] {
        let mut details = delivery();
        details[field] = json!(value);
        let (status, _) = guest.order("order-ref-0003", &[("fern", 1)], json!({"delivery": details})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
    }
    let (status, _) = guest.order("order-ref-0003", &[("fern", 1)], json!({"delivery": {}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(guest.orders().await.is_empty(), "nothing is saved when details are invalid");
}

#[tokio::test]
async fn prices_and_totals_come_from_the_server() {
    let server = server("orders-price");
    let mut admin = Browser::admin(&server).await;
    let mut guest = Browser::new(&server);
    // Whatever the page writes about money is not used.
    let (_, view) = guest
        .post("/api/activity", json!({
            "kind": "cart_order", "order_id": "order-ref-0001", "delivery": delivery(), "total": 1, "amount": 1,
            "items": [{"product_id": "orchid", "quantity": 2, "price": 1, "name": "Free orchid", "shop_id": 99}]
        }))
        .await;
    let order = &view["placed"][0];
    assert_eq!((order["total"].as_i64(), order["items"][0]["price"].as_i64()), (Some(8400), Some(4200)));
    assert_eq!(order["items"][0]["name"], "White Orchid");

    let quote = |items: Value| json!({ "items": items });
    let (_, before) = guest.post("/api/orders/quote", quote(json!([{"product_id": "orchid", "quantity": 2}]))).await;
    assert_eq!(before["total"], 8400);
    admin.put("/api/admin/products/orchid", json!({"name": "White Orchid", "type": "Plants", "price": 5000, "height_cm": 48})).await;
    // The price rose after the customer saw the total: ask again, order nothing.
    let (status, body) = guest.order("order-ref-0002", &[("orchid", 2)], json!({"expected_total": 8400})).await;
    assert_eq!((status, body["total"].as_i64()), (StatusCode::CONFLICT, Some(10_000)));
    assert_eq!(guest.orders().await.len(), 1);
    let (status, view) = guest.order("order-ref-0002", &[("orchid", 2)], json!({"expected_total": 10_000})).await;
    assert_eq!((status, view["placed"][0]["total"].as_i64()), (StatusCode::OK, Some(10_000)));
    let orders = guest.orders().await;
    assert_eq!(orders[1]["total"], 8400, "an earlier order keeps its price");

    // Large orders add up without running over.
    admin.put("/api/admin/products/orchid", json!({"name": "White Orchid", "type": "Plants", "price": 10_000_000, "height_cm": 48})).await;
    admin.put("/api/admin/products/fern", json!({"name": "Boston Fern", "type": "Plants", "price": 10_000_000, "height_cm": 30})).await;
    let items: Vec<(&str, u32)> = vec![("orchid", 99), ("fern", 99), ("calla", 99)];
    let (status, view) = guest.order("order-ref-0003", &items, json!({})).await;
    assert_eq!((status, view["placed"][0]["total"].as_i64()), (StatusCode::OK, Some(99 * 20_000_000 + 99 * 3600)));
}

#[tokio::test]
async fn one_checkout_becomes_one_order_for_each_shop() {
    let server = server("orders-shops");
    let mut admin = Browser::admin(&server).await;
    let greens = second_shop(&mut admin, None).await;
    admin.put(&format!("/api/admin/shops/{greens}/payment"), json!({"on_delivery": true, "delivery_fee": 350})).await;
    let mut guest = Browser::new(&server);
    let cart = [("kentia_palm", 2), ("orchid", 1), ("fern", 1)];
    let (_, quote) = guest.post("/api/orders/quote", json!({"items": cart.map(|(id, n)| json!({"product_id": id, "quantity": n}))})).await;
    assert_eq!(quote["shops"].as_array().unwrap().len(), 2);
    assert_eq!((quote["shops"][0]["name"].as_str(), quote["shops"][0]["total"].as_i64(), quote["shops"][0]["delivery_fee"].is_null()), (Some("CASINI"), Some(7000), true));
    assert_eq!((quote["shops"][1]["goods"].as_i64(), quote["shops"][1]["delivery_fee"].as_i64(), quote["shops"][1]["total"].as_i64()), (Some(10_800), Some(350), Some(11_150)));
    let total = quote["total"].as_i64().unwrap();
    assert_eq!(total, 18_150);
    let (status, view) = guest.order("order-ref-0001", &cart, json!({"expected_total": total})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let placed = view["placed"].as_array().unwrap();
    assert_eq!(placed.len(), 2);
    assert_eq!((placed[0]["shop"]["name"].as_str(), placed[0]["total"].as_i64()), (Some("CASINI"), Some(7000)));
    assert_eq!((placed[1]["shop"]["name"].as_str(), placed[1]["goods"].as_i64(), placed[1]["total"].as_i64()), (Some("Nairobi Greens"), Some(10_800), Some(11_150)));
    assert_eq!(placed[0]["checkout"], placed[1]["checkout"]);
    // Again: the same two orders.
    let (_, again) = guest.order("order-ref-0001", &cart, json!({})).await;
    assert_eq!(again["placed"][1]["number"], placed[1]["number"]);
    assert_eq!(guest.orders().await.len(), 2);
    // One shop at a time moves its order.
    admin.put(&format!("/api/admin/orders/{}", placed[1]["id"]), json!({"status": "confirmed"})).await;
    let statuses: Vec<Value> = guest.orders().await.iter().map(|order| order["status"].clone()).collect();
    assert_eq!(statuses, ["confirmed", "placed"]);
}

#[tokio::test]
async fn a_practice_run_checks_everything_and_orders_nothing() {
    let server = server("orders-practice");
    set_stock(&server, "orchid", 3);
    let mut guest = Browser::new(&server);
    let (status, view) = guest.order("order-ref-0001", &[("orchid", 2)], json!({"practice": true, "expected_total": 8400})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["practice"]["total"], 8400);
    assert!(view.get("placed").is_none());
    assert_eq!((&view["orders"], &view["personalized"]), (&json!([]), &json!(false)), "the shopper's own record stays empty");
    let (status, _) = guest.order("order-ref-0001", &[("orchid", 4)], json!({"practice": true})).await;
    assert_eq!(status, StatusCode::CONFLICT, "practice behaves like the real thing");
    assert!(guest.orders().await.is_empty());
    assert_eq!(stock(&server, "orchid"), Some(3));
    let mut admin = Browser::admin(&server).await;
    with_till(&mut admin, true).await;
    let (status, view) = guest.order("order-ref-0001", &[("orchid", 1)], json!({"practice": true})).await;
    assert_eq!(status, StatusCode::OK, "no way to pay needs to be chosen: {view}");
    let list = admin.get("/api/admin/orders").await;
    assert_eq!((&list["orders"], &list["counts"]["total"]), (&json!([]), &json!(0)));
}

/* ---------- stock ---------- */

#[tokio::test]
async fn two_customers_cannot_both_buy_the_last_piece() {
    let server = server("stock-last");
    set_stock(&server, "orchid", 3);
    let answers = all((0..10).map(|n| {
        let mut guest = Browser::new(&server);
        async move { guest.order(&format!("order-ref-{n:04}"), &[("orchid", 1), ("fern", 1)], json!({})).await }
    }))
    .await;
    let (won, lost): (Vec<_>, Vec<_>) = answers.into_iter().partition(|(status, _)| *status == StatusCode::OK);
    assert_eq!((won.len(), lost.len()), (3, 7));
    for (status, body) in lost {
        assert_eq!((status, body["product_id"].as_str(), body["stock"].as_i64()), (StatusCode::CONFLICT, Some("orchid"), Some(0)), "{body}");
    }
    assert_eq!(stock(&server, "orchid"), Some(0));
    assert_eq!(stock(&server, "fern"), None, "products without a number are not counted");
}

#[tokio::test]
async fn a_checkout_takes_everything_or_nothing() {
    let server = server("stock-all");
    set_stock(&server, "calla", 5);
    set_stock(&server, "orchid", 1);
    let mut guest = Browser::new(&server);
    let (status, body) = guest.order("order-ref-0001", &[("calla", 2), ("orchid", 2)], json!({})).await;
    assert_eq!((status, body["stock"].as_i64()), (StatusCode::CONFLICT, Some(1)), "{body}");
    assert_eq!((stock(&server, "calla"), stock(&server, "orchid")), (Some(5), Some(1)));
    assert!(guest.orders().await.is_empty());
    // The cart page hears about it before the checkout.
    let (_, quote) = guest.post("/api/orders/quote", json!({"items": [{"product_id": "orchid", "quantity": 2}, {"product_id": "gone_plant", "quantity": 1}]})).await;
    let problems: Vec<&str> = quote["problems"].as_array().unwrap().iter().map(|p| p["product_id"].as_str().unwrap()).collect();
    assert_eq!(problems, ["orchid", "gone_plant"]);
}

#[tokio::test]
async fn a_cancelled_order_puts_its_products_back_once() {
    let server = server("stock-back");
    set_stock(&server, "orchid", 5);
    let mut admin = Browser::admin(&server).await;
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0001").await;
    assert_eq!(stock(&server, "orchid"), Some(3));
    // The customer and the shop press cancel at the same moment.
    let answers = all((0..6).map(|n| {
        let mut who = if n % 2 == 0 { guest.clone() } else { admin.clone() };
        async move {
            match n % 2 {
                0 => who.send("POST", "/api/orders/CU-000001/cancel", None).await.0,
                _ => who.send("PUT", "/api/admin/orders/1", Some(json!({"status": "cancelled"}))).await.0,
            }
        }
    }))
    .await;
    assert_eq!(answers.iter().filter(|status| **status == StatusCode::OK).count(), 1, "{answers:?}");
    assert!(answers.iter().all(|status| matches!(*status, StatusCode::OK | StatusCode::CONFLICT)), "{answers:?}");
    assert_eq!(stock(&server, "orchid"), Some(5));
    assert_eq!(guest.orders().await[0]["events"].as_array().unwrap().len(), 2);

    // An order from before the shop counted this product gives nothing back.
    guest.order("order-ref-0002", &[("calla", 2)], json!({})).await;
    set_stock(&server, "calla", 4);
    admin.put("/api/admin/orders/2", json!({"status": "confirmed"})).await;
    admin.put("/api/admin/orders/2", json!({"status": "cancelled", "note": "Broken in the van"})).await;
    assert_eq!(stock(&server, "calla"), Some(4));
}

/* ---------- payment ---------- */

/// CASINI takes M-Pesa on a till, and payment on delivery when `on_delivery` is set.
async fn with_till(admin: &mut Browser, on_delivery: bool) {
    admin.put("/api/admin/shops/1/payment", json!({"mpesa_kind": "till", "mpesa_number": "123 456", "mpesa_name": "Casini Test", "on_delivery": on_delivery})).await;
}

#[tokio::test]
async fn the_customer_hands_in_a_code_and_only_the_shop_confirms_it() {
    let server = server("payment");
    let mut admin = Browser::admin(&server).await;
    with_till(&mut admin, false).await;
    let mut guest = Browser::new(&server);
    let (_, view) = guest.place("order-ref-0001").await;
    let payment = &view["placed"][0]["payment"];
    assert_eq!((payment["method"].as_str(), payment["status"].as_str()), (Some("mpesa"), Some("unpaid")));
    assert_eq!(payment["mpesa"], json!({"kind": "till", "number": "123456", "account": "", "name": "Casini Test"}));

    for wrong in ["", "SLP4K7XQ2", "SLP4K7XQ2M1", "SLP4K7XQ2-", "PAID"] {
        let (status, _) = guest.post("/api/orders/CU-000001/payment", json!({"code": wrong})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    // A code is a claim, whatever else the request says.
    let (status, order) = guest.post("/api/orders/CU-000001/payment", json!({"code": " slp4k7xq2m ", "status": "paid", "payment_status": "paid"})).await;
    assert_eq!((status, order["payment"]["status"].as_str(), order["payment"]["code"].as_str()), (StatusCode::OK, Some("submitted"), Some("SLP4K7XQ2M")));
    guest.sign_up("amani@example.com").await;
    let (status, _) = guest.send("PUT", "/api/admin/orders/1/payment", Some(json!({"status": "paid"}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = Browser::new(&server).send("PUT", "/api/admin/orders/1/payment", Some(json!({"status": "paid"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(guest.orders().await[0]["payment"]["status"], "submitted");

    let list = admin.get("/api/admin/orders?payment=submitted").await;
    assert_eq!((list["orders"].as_array().unwrap().len(), list["counts"]["payments_to_check"].as_i64()), (1, Some(1)));
    let order = admin.put("/api/admin/orders/1/payment", json!({"status": "paid"})).await;
    assert_eq!(order["payment"]["events"].as_array().unwrap().len(), 2);
    assert_eq!(order["payment"]["events"][1]["actor"], "admin:admin@example.com");
    let own = guest.orders().await.remove(0);
    assert_eq!((own["payment"]["status"].as_str(), own["payment"]["events"][1]["actor"].as_str()), (Some("paid"), Some("shop")), "customers see no staff names");
    assert!(own["payment"]["mpesa"].is_null(), "nothing left to pay");
    let (status, _) = guest.post("/api/orders/CU-000001/payment", json!({"code": "AAAAAAAAA1"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "a paid order takes no new code");
}

#[tokio::test]
async fn one_payment_settles_one_order_and_a_wrong_code_can_be_corrected() {
    let server = server("payment-code");
    let mut admin = Browser::admin(&server).await;
    with_till(&mut admin, true).await;
    let mpesa = json!({"payments": {"1": "mpesa"}});
    let mut guest = Browser::new(&server);
    guest.order("order-ref-0001", &[("fern", 1)], mpesa.clone()).await;
    guest.order("order-ref-0002", &[("fern", 1)], mpesa).await;
    guest.order("order-ref-0003", &[("fern", 1)], json!({"payments": {"1": "on_delivery"}})).await;
    guest.post("/api/orders/CU-000001/payment", json!({"code": "SLP4K7XQ2M"})).await;
    let (status, _) = guest.post("/api/orders/CU-000002/payment", json!({"code": "slp4k7xq2m"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "used for the first order");
    let (status, _) = guest.post("/api/orders/CU-000003/payment", json!({"code": "SLP4K7XQ2N"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "this one is paid on delivery");
    // The shop does not find the money; the customer sends the right code.
    let order = admin.put("/api/admin/orders/1/payment", json!({"status": "unpaid", "note": "No payment with this code"})).await;
    assert_eq!((order["payment"]["status"].as_str(), order["payment"]["code"].as_str()), (Some("unpaid"), Some("")));
    let (status, _) = guest.post("/api/orders/CU-000001/payment", json!({"code": "SLP4K7XQ2P"})).await;
    assert_eq!(status, StatusCode::OK);
    // Somebody with number and phone may hand in the code too, nobody else.
    let mut other = Browser::new(&server);
    assert_eq!(other.post("/api/orders/CU-000002/payment", json!({"code": "SLP4K7XQ2Q"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(other.post("/api/orders/CU-000002/payment", json!({"code": "SLP4K7XQ2Q", "phone": "0799999999"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(other.post("/api/orders/CU-000002/payment", json!({"code": "SLP4K7XQ2Q", "phone": "+254712345678"})).await.0, StatusCode::OK);
    // Cash at the door.
    let order = admin.put("/api/admin/orders/3/payment", json!({"status": "paid", "note": "Cash"})).await;
    assert_eq!(order["payment"]["status"], "paid");
    let (status, _) = admin.send("PUT", "/api/admin/orders/3/payment", Some(json!({"status": "submitted"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn cancelling_a_paid_order_asks_the_shop_for_a_refund() {
    let server = server("payment-refund");
    let mut admin = Browser::admin(&server).await;
    with_till(&mut admin, false).await;
    let mut guest = Browser::new(&server);
    for (n, code) in [(1, Some("SLP4K7XQ21")), (2, Some("SLP4K7XQ22")), (3, None)] {
        guest.place(&format!("order-ref-000{n}")).await;
        if let Some(code) = code {
            guest.post(&format!("/api/orders/{n}/payment"), json!({"code": code})).await;
        }
    }
    admin.put("/api/admin/orders/1/payment", json!({"status": "paid"})).await;
    for n in 1..=3 {
        let (status, _) = guest.send("POST", &format!("/api/orders/{n}/cancel"), None).await;
        assert_eq!(status, StatusCode::OK);
    }
    let states: Vec<Value> = guest.orders().await.iter().rev().map(|order| order["payment"]["status"].clone()).collect();
    assert_eq!(states, ["refund_due", "refund_due", "unpaid"]);
    assert_eq!(admin.get("/api/admin/orders").await["counts"]["refunds_due"], 2);
    assert_eq!(admin.put("/api/admin/orders/1/payment", json!({"status": "refunded"})).await["payment"]["status"], "refunded");
    assert_eq!(admin.put("/api/admin/orders/2/payment", json!({"status": "unpaid", "note": "No money came in"})).await["payment"]["status"], "unpaid");
    let (status, _) = guest.post("/api/orders/3/payment", json!({"code": "SLP4K7XQ23"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "nobody pays for a cancelled order");
    // Unless the money was already on its way: then it has to go back.
    let (status, _) = admin.send("PUT", "/api/admin/orders/3/payment", Some(json!({"status": "paid"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let order = admin.put("/api/admin/orders/3/payment", json!({"status": "refund_due", "code": "SLP4K7XQ23"})).await;
    assert_eq!((order["payment"]["code"].as_str(), &order["payment"]["next"]), (Some("SLP4K7XQ23"), &json!(["refunded", "unpaid"])));
}

#[tokio::test]
async fn a_payment_and_a_cancellation_at_the_same_moment_end_in_a_refund() {
    let server = server("payment-race");
    let mut admin = Browser::admin(&server).await;
    let mut guest = Browser::new(&server);
    for n in 1..=8 {
        guest.order(&format!("order-ref-{n:04}"), &[("fern", 1)], json!({})).await;
    }
    all((0..16).map(|n| {
        let (id, mut who) = (n / 2 + 1, if n % 2 == 0 { guest.clone() } else { admin.clone() });
        async move {
            match n % 2 {
                0 => who.send("POST", &format!("/api/orders/{id}/cancel"), None).await,
                _ => who.send("PUT", &format!("/api/admin/orders/{id}/payment"), Some(json!({"status": "paid"}))).await,
            }
        }
    }))
    .await;
    for order in admin.get("/api/admin/orders").await["orders"].as_array().unwrap() {
        assert_eq!(order["status"], "cancelled");
        let paid = order["payment"]["events"].as_array().unwrap().iter().any(|event| event["status"] == "paid");
        assert_eq!(order["payment"]["status"], if paid { "refund_due" } else { "unpaid" }, "{order}");
    }
}

#[tokio::test]
async fn customers_choose_among_the_ways_a_shop_takes_money() {
    let server = server("payment-choice");
    let mut admin = Browser::admin(&server).await;
    let mut guest = Browser::new(&server);
    let (status, _) = guest.order("order-ref-0001", &[("fern", 1)], json!({"payments": {"1": "mpesa"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "this shop has no till");
    with_till(&mut admin, true).await;
    let (status, body) = guest.order("order-ref-0001", &[("fern", 1)], json!({})).await;
    assert_eq!((status, body["shop_id"].as_i64()), (StatusCode::BAD_REQUEST, Some(1)), "two ways: the customer chooses");
    let (status, _) = guest.order("order-ref-0001", &[("fern", 1)], json!({"payments": {"1": "for free"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, view) = guest.order("order-ref-0001", &[("fern", 1)], json!({"payments": {"1": "on_delivery"}})).await;
    assert_eq!((status, view["placed"][0]["payment"]["method"].as_str()), (StatusCode::OK, Some("on_delivery")));
    // With a paybill, the order number is the account unless the shop has a fixed one.
    admin.put("/api/admin/shops/1/payment", json!({"mpesa_kind": "paybill", "mpesa_number": "400200", "on_delivery": false})).await;
    let (_, view) = guest.order("order-ref-0002", &[("fern", 1)], json!({})).await;
    assert_eq!(view["placed"][0]["payment"]["mpesa"]["account"], "CU-000002");
    admin.put("/api/admin/shops/1/payment", json!({"mpesa_kind": "paybill", "mpesa_number": "400200", "mpesa_account": "PLANTS", "on_delivery": false})).await;
    assert_eq!(guest.orders().await[0]["payment"]["mpesa"]["account"], "PLANTS");
}

/* ---------- following an order ---------- */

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
    Browser::admin(&server).await.put("/api/admin/orders/2", json!({"status": "confirmed"})).await;
    let (status, _) = guest.send("POST", "/api/orders/CU-000002/cancel", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn admins_move_orders_through_each_status() {
    let server = server("orders-admin");
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0007").await;
    let (status, _, _) = call(&server, "GET", "/api/admin/orders", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut admin = Browser::admin(&server).await;
    let list = admin.get("/api/admin/orders?status=placed").await;
    assert_eq!(list["counts"]["new"], 1);
    assert_eq!(list["orders"][0]["customer"]["phone"], "0712 345 678");
    // Skipping a step is refused.
    let (status, _) = admin.send("PUT", "/api/admin/orders/1", Some(json!({"status": "delivered"}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for next in ["confirmed", "preparing", "out_for_delivery", "delivered"] {
        let order = admin.put("/api/admin/orders/1", json!({"status": next, "note": "ok"})).await;
        assert_eq!(order["status"], next);
    }
    let (status, _) = admin.send("PUT", "/api/admin/orders/1", Some(json!({"status": "cancelled"}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "delivered orders are final");
    let order = admin.get("/api/admin/orders/1").await;
    assert_eq!(order["events"].as_array().expect("events").len(), 5);
    assert_eq!(order["events"][4]["actor"], "admin:admin@example.com");
    assert_eq!(guest.orders().await[0]["events"][4]["actor"], "shop", "customers see no staff names");
    let found = admin.get("/api/admin/orders?q=0712345678").await;
    assert_eq!(found["orders"].as_array().expect("orders").len(), 1, "search by phone");
    assert_eq!(admin.get("/api/admin/orders?shop=999").await["orders"], json!([]));
}

#[tokio::test]
async fn a_long_list_of_orders_comes_in_pages() {
    let server = server("orders-pages");
    let mut guest = Browser::new(&server);
    guest.place("order-ref-0001").await;
    let db = server.database();
    for n in 2..=130 {
        db.get()
            .unwrap()
            .execute(
                "INSERT INTO orders (ref, checkout, shopper_key, shop_id, total, status, created_at, updated_at) VALUES (?1, ?1, 'guest-test', 1, 100, 'placed', 1, 1)",
                [format!("order-ref-{n:04}")],
            )
            .unwrap();
    }
    let mut admin = Browser::admin(&server).await;
    let first = admin.get("/api/admin/orders").await;
    let orders = first["orders"].as_array().unwrap();
    assert_eq!((orders.len(), first["more"].as_bool(), first["counts"]["total"].as_i64()), (100, Some(true), Some(130)));
    let last = orders[99]["id"].as_i64().unwrap();
    let second = admin.get(&format!("/api/admin/orders?before={last}")).await;
    let orders = second["orders"].as_array().unwrap();
    assert_eq!((orders.len(), second["more"].as_bool()), (30, Some(false)));
    assert_eq!((orders[0]["id"].as_i64().unwrap(), orders[29]["items"].as_array().unwrap().len()), (last - 1, 2));
}
