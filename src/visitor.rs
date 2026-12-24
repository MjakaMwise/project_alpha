// Who is asking: a signed-in account, or a guest. A guest gets an id with the server's signature
// in a cookie, so a browser never decides whose saves and orders it sees or adds to.
use crate::{
    ApiError, App,
    auth::{User, cookie, cookie_value, db_error, hex, random_token, session_user},
    database::{Connection, params},
    error, store,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use std::sync::Arc;

const COOKIE: &str = "customize_guest";
const GUEST_SECONDS: i64 = 365 * 24 * 60 * 60;

pub struct Visitor {
    /// Names this visitor's record of saves and orders: `user-<id>` or `guest-<id>`.
    pub key: String,
    pub user: Option<User>,
    cookie: Option<String>,
}

fn signature(secret: &str, id: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length works");
    mac.update(id.as_bytes());
    mac
}

fn signed(secret: &str, id: &str) -> String {
    format!("{id}.{}", hex(&signature(secret, id).finalize().into_bytes()))
}

/// The guest id in the cookie, if this server signed it.
fn guest_id(secret: &str, headers: &HeaderMap) -> Option<String> {
    let value = cookie_value(headers, COOKIE)?;
    let (id, given) = value.split_once('.')?;
    let given: Vec<u8> = (0..given.len())
        .step_by(2)
        .map(|at| given.get(at..at + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
        .collect::<Option<_>>()?;
    signature(secret, id).verify_slice(&given).ok()?;
    Some(id.to_string())
}

/// The record of the guest behind this browser, whoever is signed in right now.
pub fn guest_key(app: &App, headers: &HeaderMap) -> Option<String> {
    guest_id(&app.guest_secret, headers).map(|id| format!("guest-{id}"))
}

impl Visitor {
    pub fn of(app: &App, conn: &Connection, headers: &HeaderMap) -> Result<Visitor, ApiError> {
        if let Some(user) = session_user(conn, headers)? {
            return Ok(Visitor { key: crate::user_key(user.id), user: Some(user), cookie: None });
        }
        let id = guest_id(&app.guest_secret, headers).unwrap_or_else(|| random_token(16));
        Ok(Visitor {
            key: format!("guest-{id}"),
            user: None,
            // Sent every time, so a guest who comes back within a year stays the same guest.
            cookie: Some(cookie(app, headers, COOKIE, &signed(&app.guest_secret, &id), GUEST_SECONDS)),
        })
    }

    pub fn user_id(&self) -> Option<i64> {
        self.user.as_ref().map(|user| user.id)
    }

    pub fn answer(self, body: Value) -> Response {
        match self.cookie {
            Some(cookie) => ([(header::SET_COOKIE, cookie)], Json(body)).into_response(),
            None => Json(body).into_response(),
        }
    }
}

/// The key guest ids are signed with. It is made once and lives with the data.
pub fn guest_secret(conn: &Connection) -> rusqlite::Result<String> {
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('guest_secret', ?1)",
        params![random_token(32)],
    )?;
    conn.query_row("SELECT value FROM meta WHERE key = 'guest_secret'", [], |row| row.get(0))
}

#[derive(Deserialize)]
pub struct Device {
    device: String,
}

/// Browsers used to name their own record with a random UUID. This moves such a record to the
/// visitor who still knows it, once.
pub async fn claim_device(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<Device>) -> Result<Response, ApiError> {
    let uuid = body.device.len() == 36
        && body.device.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if !uuid {
        return Err(error(StatusCode::BAD_REQUEST, "Unknown device."));
    }
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(db_error)?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    store::adopt(&conn, &body.device, &visitor.key, visitor.user_id()).map_err(db_error)?;
    conn.commit().map_err(db_error)?;
    Ok(visitor.answer(json!({ "ok": true })))
}
