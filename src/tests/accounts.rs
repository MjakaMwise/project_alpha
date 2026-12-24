// Signing up, signing in and out.
use super::*;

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

fn wrong_login(email: &str) -> Option<Value> {
    Some(json!({"email": email, "password": "not-the-password"}))
}

#[tokio::test]
async fn many_tries_at_the_same_moment_do_not_get_around_the_limit() {
    let server = server("parallel-login");
    let tries: Vec<_> = (0..25)
        .map(|_| {
            let router = server.router.clone();
            tokio::spawn(async move { exchange(&router, "POST", "/api/auth/login", &[("peer", "203.0.113.5")], wrong_login("admin@example.com")).await.0 })
        })
        .collect();
    let mut checked = 0;
    for answer in tries {
        match answer.await.unwrap() {
            StatusCode::UNAUTHORIZED => checked += 1,
            status => assert_eq!(status, StatusCode::TOO_MANY_REQUESTS),
        }
    }
    assert_eq!(checked, 5);
}

#[tokio::test]
async fn sign_in_tries_are_limited_per_person_per_account_and_per_address() {
    let server = server("login-limits");
    let right = Some(json!({"email": "admin@example.com", "password": "admin-password"}));
    let login = async |headers: &[(&str, &str)], body: Option<Value>| exchange(&server.router, "POST", "/api/auth/login", headers, body).await.0;

    // Someone who guesses is stopped; the owner of the account, elsewhere, is not.
    for _ in 0..5 {
        assert_eq!(login(&[("peer", "203.0.113.5")], wrong_login("admin@example.com")).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login(&[("peer", "203.0.113.5")], right.clone()).await, StatusCode::TOO_MANY_REQUESTS);
    // Writing another address into the request does not help.
    assert_eq!(login(&[("peer", "203.0.113.5"), ("x-forwarded-for", "198.51.100.77")], right.clone()).await, StatusCode::TOO_MANY_REQUESTS);
    for _ in 0..40 {
        assert_eq!(login(&[("peer", "198.51.100.1")], right.clone()).await, StatusCode::OK, "signing in rightly is never limited");
    }
    // Behind a web server the visitor's address counts, not the web server's.
    for visitor in 1..=5 {
        for _ in 0..5 {
            let status = login(&[("peer", "127.0.0.1"), ("x-forwarded-for", &format!("8.8.8.8, 192.0.2.{visitor}"))], wrong_login("admin@example.com")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
    }
    // Thirty wrong tries from everywhere together close the account for a while.
    assert_eq!(login(&[("peer", "198.51.100.1")], right.clone()).await, StatusCode::TOO_MANY_REQUESTS);

    // One address trying many accounts.
    for account in 0..50 {
        assert_eq!(login(&[("peer", "203.0.113.80")], wrong_login(&format!("person{account}@example.com"))).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login(&[("peer", "203.0.113.80")], wrong_login("person51@example.com")).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(login(&[("peer", "203.0.113.81")], wrong_login("person51@example.com")).await, StatusCode::UNAUTHORIZED);
}
