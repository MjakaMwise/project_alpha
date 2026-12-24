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
