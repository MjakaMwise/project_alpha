// Accounts and sessions: signup, login, logout, "who am I", new passwords, and the first admin.
use crate::{
    ApiError, App, error,
    limits::{Origin, Rule},
    store, visitor,
};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::SaltString,
};
use rand_core::{OsRng, RngCore};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use crate::database::{Connection, Transaction, params};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;

const COOKIE: &str = "customize_session";
const SESSION_SECONDS: i64 = 30 * 24 * 60 * 60;
/// A link for a new password works once, within a day.
const RESET_SECONDS: i64 = 24 * 60 * 60;
pub const ROLES: [&str; 3] = ["shopper", "shop_owner", "admin"];

#[derive(Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub created_at: i64,
}

impl User {
    pub fn from_row(row: &crate::database::Row) -> rusqlite::Result<User> {
        Ok(User {
            id: row.get("id")?,
            name: row.get("name")?,
            email: row.get("email")?,
            role: row.get("role")?,
            created_at: row.get("created_at")?,
        })
    }
}

pub fn db_error(cause: rusqlite::Error) -> ApiError {
    eprintln!("Database error: {cause}");
    error(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong. Try again.")
}

pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 hashing")
        .to_string()
}

fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

/// Checking or making a password hash needs much memory on purpose. A few at a time keep a small
/// server alive when many people, or one program, sign in at once.
async fn one_of_a_few<T>(work: impl FnOnce() -> T) -> T {
    static TURNS: Semaphore = Semaphore::const_new(4);
    let _turn = TURNS.acquire().await;
    work()
}

/// Used when the email is unknown, so a failed login takes as long either way.
fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("customize-placeholder-password"))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `bytes` random bytes, written as text.
pub fn random_token(bytes: usize) -> String {
    let mut token = vec![0u8; bytes];
    OsRng.fill_bytes(&mut token);
    hex(&token)
}

fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

pub fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else { return false };
    email.len() <= 254
        && !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !email.contains(char::is_whitespace)
        && !domain.contains('@')
}

pub fn valid_password(password: &str) -> Result<(), ApiError> {
    let length = password.chars().count();
    if length < 8 {
        return Err(error(StatusCode::BAD_REQUEST, "Use a password of at least 8 characters."));
    }
    if length > 128 {
        return Err(error(StatusCode::BAD_REQUEST, "Use a password of at most 128 characters."));
    }
    Ok(())
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(found, _)| *found == name)
        .map(|(_, value)| value.to_string())
}

/// A cookie that page scripts cannot read. Over https it is marked Secure, so the browser never
/// sends it over an open connection.
pub fn cookie(app: &App, headers: &HeaderMap, name: &str, value: &str, max_age: i64) -> String {
    let secure = if app.over_https(headers) { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, COOKIE).filter(|value| (32..=128).contains(&value.len()))
}

/// The signed-in user for this request, if the session cookie is valid and unexpired.
pub fn session_user(conn: &Connection, headers: &HeaderMap) -> Result<Option<User>, ApiError> {
    let Some(token) = session_token(headers) else { return Ok(None) };
    conn.query_row(
        "SELECT u.* FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?1 AND s.expires_at > ?2",
        params![token_hash(&token), store::now()],
        User::from_row,
    )
    .optional()
    .map_err(db_error)
}

/// Someone who works for a shop: an admin for every shop, a shop owner for their own ones.
pub struct Staff {
    user: User,
}

impl Staff {
    /// The account whose shops these are, or None for an admin.
    pub fn only(&self) -> Option<i64> {
        (self.user.role != "admin").then_some(self.user.id)
    }

    pub fn id(&self) -> i64 {
        self.user.id
    }

    /// How this person appears in the history of an order.
    pub fn actor(&self) -> String {
        format!("{}:{}", if self.only().is_some() { "shop" } else { "admin" }, self.user.email)
    }
}

pub fn require_staff(conn: &Connection, headers: &HeaderMap) -> Result<Staff, ApiError> {
    match session_user(conn, headers)? {
        None => Err(error(StatusCode::UNAUTHORIZED, "Please log in.")),
        Some(user) if user.role == "admin" || user.role == "shop_owner" => Ok(Staff { user }),
        Some(_) => Err(error(StatusCode::FORBIDDEN, "Only shop owners and admins can do this.")),
    }
}

pub fn require_admin(conn: &Connection, headers: &HeaderMap) -> Result<Staff, ApiError> {
    match session_user(conn, headers)? {
        None => Err(error(StatusCode::UNAUTHORIZED, "Please log in.")),
        Some(user) if user.role == "admin" => Ok(Staff { user }),
        Some(_) => Err(error(StatusCode::FORBIDDEN, "Only admins can do this.")),
    }
}

fn start_session(app: &App, headers: &HeaderMap, conn: &Connection, user_id: i64) -> Result<String, ApiError> {
    let token = random_token(32);
    let now = store::now();
    conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now]).map_err(db_error)?;
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![token_hash(&token), user_id, now + SESSION_SECONDS],
    )
    .map_err(db_error)?;
    Ok(cookie(app, headers, COOKIE, &token, SESSION_SECONDS))
}

fn signed_in(cookie: String, user: User) -> impl IntoResponse {
    ([(header::SET_COOKIE, cookie)], Json(json!({ "user": user })))
}

/// What this browser saved and ordered as a guest now belongs to the account.
fn bring_guest_along(app: &App, headers: &HeaderMap, conn: &Transaction, user: &User) -> Result<(), ApiError> {
    match visitor::guest_key(app, headers) {
        Some(guest) => store::adopt(conn, &guest, &crate::user_key(user.id), Some(user.id)).map_err(db_error),
        None => Ok(()),
    }
}

fn person_name(text: &str) -> Result<String, ApiError> {
    let name = text.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(error(StatusCode::BAD_REQUEST, "Enter your name (up to 80 characters)."));
    }
    Ok(name.into())
}

#[derive(Deserialize)]
pub struct Signup {
    name: String,
    email: String,
    password: String,
}

pub async fn signup(State(app): State<Arc<App>>, headers: HeaderMap, origin: Origin, Json(body): Json<Signup>) -> Result<impl IntoResponse, ApiError> {
    let name = person_name(&body.name)?;
    let email = body.email.trim().to_lowercase();
    if !valid_email(&email) {
        return Err(error(StatusCode::BAD_REQUEST, "Enter a valid email address."));
    }
    valid_password(&body.password)?;
    app.limits.attempt(origin.rule("signup", 30).as_slice())?;
    let hash = one_of_a_few(|| hash_password(&body.password)).await;
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let inserted = conn.execute(
        "INSERT INTO users (name, email, password_hash, role, created_at) VALUES (?1, ?2, ?3, 'shopper', ?4)",
        params![name, email, hash, store::now()],
    );
    match inserted {
        Err(rusqlite::Error::SqliteFailure(failure, _))
            if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Err(error(StatusCode::CONFLICT, "An account with this email already exists. Log in instead."));
        }
        other => other.map_err(db_error)?,
    };
    let user = conn
        .query_row("SELECT * FROM users WHERE id = ?1", [conn.last_insert_rowid()], User::from_row)
        .map_err(db_error)?;
    bring_guest_along(&app, &headers, &conn, &user)?;
    let cookie = start_session(&app, &headers, &conn, user.id)?;
    conn.commit().map_err(db_error)?;
    Ok((StatusCode::CREATED, signed_in(cookie, user)))
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    password: String,
}

/// One person guessing, many addresses guessing one account, one address guessing many accounts.
fn login_rules(email: &str, origin: &Origin) -> Vec<Rule> {
    let mut rules = vec![(format!("login {email} from {}", origin.name()), 5), (format!("login {email}"), 30)];
    rules.extend(origin.rule("login", 50));
    rules
}

pub async fn login(State(app): State<Arc<App>>, headers: HeaderMap, origin: Origin, Json(body): Json<Login>) -> Result<impl IntoResponse, ApiError> {
    let email = body.email.trim().to_lowercase();
    let wrong = || error(StatusCode::UNAUTHORIZED, "Email or password is incorrect.");
    if !valid_email(&email) {
        return Err(wrong());
    }
    let rules = login_rules(&email, &origin);
    app.limits.attempt(&rules)?;
    let found = {
        let conn = app.conn()?;
        conn.query_row("SELECT * FROM users WHERE email = ?1", [&email], |row| {
            Ok((User::from_row(row)?, row.get::<_, String>("password_hash")?))
        })
        .optional()
        .map_err(db_error)?
    };
    let user = match found {
        Some((user, hash)) if one_of_a_few(|| verify_password(&body.password, &hash)).await => user,
        Some(_) => return Err(wrong()),
        None => {
            one_of_a_few(|| verify_password(&body.password, dummy_hash())).await;
            return Err(wrong());
        }
    };
    app.limits.give_back(&rules);
    app.limits.forget(&rules[0].0);
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    bring_guest_along(&app, &headers, &conn, &user)?;
    let cookie = start_session(&app, &headers, &conn, user.id)?;
    conn.commit().map_err(db_error)?;
    Ok(signed_in(cookie, user))
}

pub async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<impl IntoResponse, ApiError> {
    if let Some(token) = session_token(&headers) {
        let conn = app.conn()?;
        conn.execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash(&token)])
            .map_err(db_error)?;
    }
    let cookie = cookie(&app, &headers, COOKIE, "", 0);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))))
}

pub async fn me(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    Ok(Json(json!({ "user": session_user(&conn, &headers)?, "whatsapp": app.whatsapp })))
}

#[derive(Deserialize)]
pub struct Rename {
    name: String,
}

/// Someone changes the name on their own account.
pub async fn rename(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<Rename>) -> Result<Json<Value>, ApiError> {
    let name = person_name(&body.name)?;
    let conn = app.conn()?;
    let mut user = session_user(&conn, &headers)?.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "Please log in."))?;
    conn.execute("UPDATE users SET name = ?1 WHERE id = ?2", params![name, user.id]).map_err(db_error)?;
    user.name = name;
    Ok(Json(json!({ "user": user })))
}

/* ---------- a new password by link ---------- */

/// Makes a link with which an account gets a new password; an earlier link stops working. The token
/// stands behind a #: browsers keep that part to themselves, so it appears in no server log.
pub fn reset_link(tx: &Transaction, user_id: i64) -> rusqlite::Result<(String, i64)> {
    let token = random_token(32);
    let now = store::now();
    tx.execute("DELETE FROM password_resets WHERE user_id = ?1 OR expires_at <= ?2", params![user_id, now])?;
    tx.execute(
        "INSERT INTO password_resets (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![token_hash(&token), user_id, now + RESET_SECONDS],
    )?;
    Ok((format!("/auth.html#reset={token}"), now + RESET_SECONDS))
}

fn link_used() -> ApiError {
    error(StatusCode::GONE, "This link has expired or was already used. Ask the shop for a new one.")
}

/// The account a link belongs to.
fn reset_user(conn: &Connection, token: &str) -> Result<User, ApiError> {
    conn.query_row(
        "SELECT u.* FROM password_resets r JOIN users u ON u.id = r.user_id WHERE r.token_hash = ?1 AND r.expires_at > ?2",
        params![token_hash(token), store::now()],
        User::from_row,
    )
    .optional()
    .map_err(db_error)?
    .ok_or_else(link_used)
}

#[derive(Deserialize)]
pub struct ResetLink {
    token: String,
}

/// Tells the page whose password the link changes, before anything is typed.
pub async fn check_reset(State(app): State<Arc<App>>, Json(body): Json<ResetLink>) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let user = reset_user(&conn, &body.token)?;
    Ok(Json(json!({ "name": user.name, "email": user.email })))
}

#[derive(Deserialize)]
pub struct Reset {
    token: String,
    password: String,
}

/// Sets the new password and signs in. Everywhere else this account has to log in again.
pub async fn reset(State(app): State<Arc<App>>, headers: HeaderMap, origin: Origin, Json(body): Json<Reset>) -> Result<impl IntoResponse, ApiError> {
    valid_password(&body.password)?;
    reset_user(&*app.conn()?, &body.token)?;
    let hash = one_of_a_few(|| hash_password(&body.password)).await;
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let user = reset_user(&conn, &body.token)?;
    // Of two requests with the same link only one gets here first.
    if conn.execute("DELETE FROM password_resets WHERE token_hash = ?1", [token_hash(&body.token)]).map_err(db_error)? == 0 {
        return Err(link_used());
    }
    conn.execute("UPDATE users SET password_hash = ?1 WHERE id = ?2", params![hash, user.id]).map_err(db_error)?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [user.id]).map_err(db_error)?;
    bring_guest_along(&app, &headers, &conn, &user)?;
    let cookie = start_session(&app, &headers, &conn, user.id)?;
    conn.commit().map_err(db_error)?;
    for (key, _) in &login_rules(&user.email, &origin)[..2] {
        app.limits.forget(key);
    }
    Ok(signed_in(cookie, user))
}

/// Creates the first admin from CUSTOMIZE_ADMIN_EMAIL / CUSTOMIZE_ADMIN_PASSWORD when no admin exists.
pub fn ensure_admin(conn: &Connection, credentials: Option<(String, String)>) -> rusqlite::Result<()> {
    let admins: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| r.get(0))?;
    if admins > 0 {
        return Ok(());
    }
    let Some((email, password)) = credentials else {
        println!("No admin account yet. Set CUSTOMIZE_ADMIN_EMAIL and CUSTOMIZE_ADMIN_PASSWORD and restart to create one.");
        return Ok(());
    };
    let email = email.trim().to_lowercase();
    if !valid_email(&email) || valid_password(&password).is_err() {
        eprintln!("CUSTOMIZE_ADMIN_EMAIL must be an email and CUSTOMIZE_ADMIN_PASSWORD 8-128 characters. No admin was created.");
        return Ok(());
    }
    // Anybody can sign up with any email. The password written on the server decides who the admin is.
    let password = hash_password(&password);
    let promoted = conn.execute("UPDATE users SET role = 'admin', password_hash = ?1 WHERE email = ?2", params![password, email])?;
    if promoted == 0 {
        conn.execute(
            "INSERT INTO users (name, email, password_hash, role, created_at) VALUES ('Admin', ?1, ?2, 'admin', ?3)",
            params![email, password, store::now()],
        )?;
        println!("Created admin account {email}.");
    } else {
        conn.execute("DELETE FROM sessions WHERE user_id IN (SELECT id FROM users WHERE email = ?1)", [&email])?;
        println!("Made the account {email} an admin, with the password from the settings.");
    }
    Ok(())
}
