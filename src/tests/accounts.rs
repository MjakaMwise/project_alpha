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
async fn a_new_name_stays_with_the_account() {
    let server = server("rename");
    let (_, cookie, _) = call(&server, "POST", "/api/auth/signup", None, Some(json!({"name": "Amani", "email": "amani@example.com", "password": "green-leaves"}))).await;
    let cookie = cookie.expect("cookie");
    let (status, _, _) = call(&server, "PUT", "/api/auth/me", Some(&cookie), Some(json!({"name": "  Amani W. "}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, me) = call(&server, "GET", "/api/auth/me", Some(&cookie), None).await;
    assert_eq!(me["user"]["name"], "Amani W.");
    let (status, _, _) = call(&server, "PUT", "/api/auth/me", Some(&cookie), Some(json!({"name": " "}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(&server, "PUT", "/api/auth/me", None, Some(json!({"name": "Nobody"}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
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

/// Makes a link for this account and returns its token.
async fn reset_token(admin: &mut Browser, user: i64) -> String {
    let (status, link) = admin.post(&format!("/api/admin/users/{user}/reset-link"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{link}");
    link["path"].as_str().unwrap().strip_prefix("/auth.html#reset=").expect("the token stays in the browser").to_string()
}

#[tokio::test]
async fn an_admin_makes_a_link_for_a_new_password() {
    let server = server("reset");
    let mut admin = Browser::admin(&server).await;
    let mut phone = Browser::new(&server);
    phone.sign_up("amani@example.com").await;
    phone.place("order-ref-0001").await;
    // Only admins make links.
    assert_eq!(phone.post("/api/admin/users/1/reset-link", json!({})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(Browser::new(&server).post("/api/admin/users/2/reset-link", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(admin.post("/api/admin/users/99/reset-link", json!({})).await.0, StatusCode::NOT_FOUND);

    let first = reset_token(&mut admin, 2).await;
    let token = reset_token(&mut admin, 2).await;
    let mut laptop = Browser::new(&server);
    assert_eq!(laptop.post("/api/auth/reset/check", json!({"token": first})).await.0, StatusCode::GONE, "a new link replaces the one before");
    let (_, whose) = laptop.post("/api/auth/reset/check", json!({"token": token})).await;
    assert_eq!(whose["email"], "amani@example.com");
    assert_eq!(laptop.post("/api/auth/reset", json!({"token": token, "password": "short"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(laptop.post("/api/auth/reset", json!({"token": "wrong", "password": "new-password"})).await.0, StatusCode::GONE);

    // Locked out after too many tries: the link opens the account again.
    for _ in 0..6 {
        laptop.post("/api/auth/login", json!({"email": "amani@example.com", "password": "not-this-one"})).await;
    }
    let (status, body) = laptop.post("/api/auth/reset", json!({"token": token, "password": "new-password"})).await;
    assert_eq!((status, body["user"]["email"].as_str()), (StatusCode::OK, Some("amani@example.com")));
    assert_eq!(laptop.orders().await.len(), 1, "signed in, with everything that was there");
    assert!(phone.get("/api/auth/me").await["user"].is_null(), "every other device has to log in again");
    laptop.log_in("amani@example.com", "new-password").await;
    let (status, _) = laptop.post("/api/auth/login", json!({"email": "amani@example.com", "password": "green-leaves"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Once is enough.
    assert_eq!(laptop.post("/api/auth/reset", json!({"token": token, "password": "another-password"})).await.0, StatusCode::GONE);
}

#[tokio::test]
async fn a_link_for_a_new_password_works_once_and_for_one_day() {
    let server = server("reset-once");
    let mut admin = Browser::admin(&server).await;
    let mut shopper = Browser::new(&server);
    shopper.sign_up("amani@example.com").await;
    let token = reset_token(&mut admin, 2).await;
    let mut both = Vec::new();
    for n in 0..4 {
        let (mut browser, token) = (Browser::new(&server), token.clone());
        both.push(tokio::spawn(async move { browser.post("/api/auth/reset", json!({"token": token, "password": format!("new-password-{n}")})).await.0 }));
    }
    let mut worked = 0;
    for one in both {
        worked += usize::from(one.await.unwrap() == StatusCode::OK);
    }
    assert_eq!(worked, 1);

    let token = reset_token(&mut admin, 2).await;
    server.database().get().unwrap().execute("UPDATE password_resets SET expires_at = ?1", [store::now()]).unwrap();
    let (status, _) = shopper.post("/api/auth/reset", json!({"token": token, "password": "new-password"})).await;
    assert_eq!(status, StatusCode::GONE);
    // The data holds no link that works.
    let token = reset_token(&mut admin, 2).await;
    let kept: String = server.database().get().unwrap().query_row("SELECT token_hash FROM password_resets", [], |r| r.get(0)).unwrap();
    assert_ne!(kept, token);
}

#[tokio::test]
async fn an_admin_who_is_locked_out_gets_a_link_on_the_server() {
    let server = server("reset-command");
    let mut settings = Server::settings(&server.dir, server.postgres.as_deref());
    settings.public_url = Some("https://shop.example.com".into());
    let link = crate::reset_link(settings, " Admin@Example.com ").expect("link");
    let token = link.strip_prefix("https://shop.example.com/auth.html#reset=").expect("whole address");
    let mut admin = Browser::new(&server);
    let (status, _) = admin.post("/api/auth/reset", json!({"token": token, "password": "a-new-admin-password"})).await;
    assert_eq!(status, StatusCode::OK);
    admin.get("/api/admin/users").await;
    assert!(crate::reset_link(Server::settings(&server.dir, server.postgres.as_deref()), "nobody@example.com").is_err());
}

#[tokio::test]
async fn the_password_in_the_settings_belongs_to_the_first_admin() {
    let mut server = server("first-admin");
    server.database().get().expect("database").execute("DELETE FROM users", []).expect("no admin yet");
    let mut early = Browser::new(&server);
    early.sign_up("admin@example.com").await;

    server.router = server.twin();
    early.router = server.router.clone();
    assert_eq!(early.get("/api/auth/me").await["user"], Value::Null, "whoever signed up with this email is logged out");
    let (status, _) = early.post("/api/auth/login", json!({"email": "admin@example.com", "password": "green-leaves"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut admin = Browser::admin(&server).await;
    admin.get("/api/admin/users").await;

    // From now on the settings change nothing: the admin stays logged in after a restart.
    admin.router = server.twin();
    admin.get("/api/admin/users").await;
}
