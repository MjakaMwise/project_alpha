use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post, put},
};
use crate::database::{Database, Lease};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tower_http::services::{ServeDir, ServeFile};
use visitor::Visitor;

mod database;
mod admin;
mod auth;
mod checkout;
mod limits;
mod orders;
mod store;
mod visitor;

#[derive(Serialize, Deserialize)]
struct Product {
    id: String,
    name: String,
    r#type: String,
    vessel: String,
    description: String,
    price: u32,
    // Real height in centimetres, used to draw the product at true size once a room is scaled.
    height_cm: u32,
    size: String,
    light: String,
    tags: Vec<String>,
    scale: f64,
    // Image path or URL. Products without one use assets/<id>.webp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<String>,
    // How many are left to sell. None means that this product is not counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stock: Option<u32>,
    // Name of the shop selling it, filled in for the shopper catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shop: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Shopper {
    previews: HashMap<String, u32>,
    saved: HashSet<String>,
    orders: Vec<Order>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Order {
    id: String,
    product_id: String,
    amount: i64,
    // Whole-cart orders list every line here. Older single-product orders leave it empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    items: Vec<OrderItem>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct OrderItem {
    product_id: String,
    quantity: u32,
}

struct App {
    db: Database,
    uploads: PathBuf,
    guest_secret: String,
    // The public address starts with https://.
    https: bool,
    limits: limits::Limits,
    whatsapp: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Interaction {
    Preview {
        product_id: String,
    },
    Save {
        product_id: String,
        saved: bool,
    },
    CartOrder(checkout::Checkout),
}

impl App {
    /// Whether this visitor came over https: a web server in front says so for each request, and
    /// CUSTOMIZE_PUBLIC_URL says so for all of them.
    fn over_https(&self, headers: &HeaderMap) -> bool {
        self.https || headers.get("x-forwarded-proto").is_some_and(|proto| proto.as_bytes().eq_ignore_ascii_case(b"https"))
    }

    /// The database connection for one request.
    fn conn(&self) -> Result<Lease<'_>, ApiError> {
        self.db.get().map_err(|cause| {
            eprintln!("No database connection: {cause}");
            error(StatusCode::SERVICE_UNAVAILABLE, "The shop cannot reach its records right now. Try again in a minute.")
        })
    }
}

type ApiError = (StatusCode, Json<Value>);

fn error(status: StatusCode, message: &str) -> ApiError {
    (status, Json(json!({ "error": message })))
}

/// The largest request the server takes: a product image.
const MAX_BODY: usize = 5 * 1024 * 1024;

/// Runs an API request on a thread that may wait for the database, so pages and pictures stay quick
/// when the database is slow. A request that fails badly still gets an answer.
async fn on_its_own_thread(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    // Read everything first: a slow phone should not keep a thread busy.
    let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "That is larger than 5 MB.").into_response();
    };
    let request = Request::from_parts(parts, Body::from(body));
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || runtime.block_on(next.run(request)))
        .await
        .unwrap_or_else(|cause| {
            eprintln!("Request failed: {cause}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong. Try again.").into_response()
        })
}

/// Every refusal looks the same to the pages. A request that cannot be read at all, for example a
/// price with a decimal point, gets a sentence for people too; the technical cause stands beside it.
async fn plain_refusals(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let json = response.headers().get(header::CONTENT_TYPE).is_some_and(|kind| kind == "application/json");
    if json || !response.status().is_client_error() {
        return response;
    }
    let status = response.status();
    let cause = axum::body::to_bytes(response.into_body(), 10_000).await.unwrap_or_default();
    let message = "The shop could not read that. Check what you entered and try again.";
    (status, Json(json!({ "error": message, "cause": String::from_utf8_lossy(&cause) }))).into_response()
}

fn valid_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Signed-in shoppers keep their activity under their account instead of this browser.
fn user_key(user_id: i64) -> String {
    format!("user-{user_id}")
}

fn catalog_view(catalog: &[Product], shopper: &Shopper) -> Value {
    let mut weights = HashMap::new();
    for product in catalog {
        let previews = shopper
            .previews
            .get(&product.id)
            .copied()
            .unwrap_or(0)
            .min(3);
        let saved = u32::from(shopper.saved.contains(&product.id));
        let purchases: u32 = shopper
            .orders
            .iter()
            .map(|order| {
                if order.items.is_empty() {
                    u32::from(order.product_id == product.id)
                } else {
                    order
                        .items
                        .iter()
                        .filter(|item| item.product_id == product.id)
                        .map(|item| item.quantity.min(3))
                        .sum()
                }
            })
            .sum();
        let weight = previews + 4 * saved + 12 * purchases;
        for tag in &product.tags {
            *weights.entry(tag).or_insert(0) += weight;
        }
    }
    let mut products: Vec<_> = catalog.iter().collect();
    products.sort_by_cached_key(|product| {
        std::cmp::Reverse(product.tags.iter().map(|tag| weights[tag]).sum::<u32>())
    });
    let personalized =
        !shopper.saved.is_empty() || !shopper.orders.is_empty() || shopper.previews.len() >= 2;
    // The tag this shopper leans toward most, so the app can say why items are ranked first.
    let top_tag = if personalized {
        weights
            .iter()
            .filter(|(_, weight)| **weight > 0)
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(tag, _)| (*tag).clone())
    } else {
        None
    };
    json!({
        "products": products,
        "saved": shopper.saved,
        "orders": shopper.orders,
        "personalized": personalized,
        "top_tag": top_tag
    })
}

/// Remembers what a shopper looked at or saved.
fn apply(catalog: &[Product], shopper: &mut Shopper, interaction: Interaction) -> Result<(), ApiError> {
    let known = |id: &str| match catalog.iter().any(|product| product.id == id) {
        true => Ok(()),
        false => Err(error(StatusCode::NOT_FOUND, "Product unavailable.")),
    };
    match interaction {
        Interaction::Preview { product_id } => {
            known(&product_id)?;
            let previews = shopper.previews.entry(product_id).or_default();
            *previews = (*previews + 1).min(3);
        }
        Interaction::Save { product_id, saved: true } => {
            known(&product_id)?;
            shopper.saved.insert(product_id);
        }
        // A product that is no longer sold can still be taken off the list.
        Interaction::Save { product_id, saved: false } => {
            shopper.saved.remove(&product_id);
        }
        Interaction::CartOrder(_) => {}
    }
    Ok(())
}

async fn catalog(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, ApiError> {
    let conn = app.conn()?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    let products = store::active_products(&conn).map_err(auth::db_error)?;
    let shopper = store::load_shopper(&conn, &visitor.key).map_err(auth::db_error)?;
    Ok(visitor.answer(catalog_view(&products, &shopper)))
}

async fn record(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    origin: limits::Origin,
    Json(interaction): Json<Interaction>,
) -> Result<Response, ApiError> {
    if matches!(interaction, Interaction::CartOrder(_)) {
        app.limits.attempt(origin.rule("orders", 40).as_slice())?;
    }
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(auth::db_error)?;
    let visitor = Visitor::of(&app, &conn, &headers)?;
    // Two requests from one shopper must not overwrite each other's changes.
    conn.take_turns(&visitor.key).map_err(auth::db_error)?;
    let mut shopper = store::load_shopper(&conn, &visitor.key).map_err(auth::db_error)?;
    let mut extra = None;
    let products = match interaction {
        Interaction::CartOrder(checkout) => {
            match checkout::place(&conn, &visitor, checkout)? {
                checkout::Outcome::Practice(cart) => extra = Some(("practice", cart)),
                checkout::Outcome::Placed(ids, order) => {
                    extra = Some(("placed", json!(orders::read(&conn, &ids, orders::Reader::Customer)?)));
                    if !shopper.orders.iter().any(|known| known.id == order.id) {
                        shopper.orders.push(order);
                    }
                }
            }
            // Read after the order, so the numbers in stock are the ones that are left.
            store::active_products(&conn).map_err(auth::db_error)?
        }
        other => {
            let products = store::active_products(&conn).map_err(auth::db_error)?;
            apply(&products, &mut shopper, other)?;
            products
        }
    };
    store::save_shopper(&conn, &visitor.key, &shopper).map_err(auth::db_error)?;
    conn.commit().map_err(auth::db_error)?;
    let mut view = catalog_view(&products, &shopper);
    if let Some((name, value)) = extra {
        view[name] = value;
    }
    Ok(visitor.answer(view))
}

/// What a server needs to know before it starts.
#[derive(Default)]
pub struct Settings {
    /// The folder with the pages and pictures.
    pub root: PathBuf,
    /// The folder for customize.db and uploaded product images. An old shoppers.json in it is
    /// imported once.
    pub data: PathBuf,
    /// Email and password of the first admin, for data without one.
    pub admin: Option<(String, String)>,
    /// PostgreSQL instead of customize.db.
    pub database_url: Option<String>,
    /// The address customers use, for example https://shop.example.com.
    pub public_url: Option<String>,
    /// WhatsApp number of the shop, for questions and forgotten passwords. Digits only.
    pub whatsapp: Option<String>,
    /// A shop to try out: every page says that no real shop receives the orders.
    pub demo: bool,
}

impl Settings {
    /// Reads everything but the folders from the environment.
    pub fn from_env(root: PathBuf, data: PathBuf) -> Self {
        let get = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Settings {
            root,
            data,
            admin: get("CUSTOMIZE_ADMIN_EMAIL")
                .zip(std::env::var("CUSTOMIZE_ADMIN_PASSWORD").ok().filter(|password| !password.is_empty())),
            // Set but empty stays visible: it is a mistake, not a wish for the local file.
            database_url: std::env::var("CUSTOMIZE_DATABASE_URL").ok(),
            public_url: get("CUSTOMIZE_PUBLIC_URL").map(|url| url.trim_end_matches('/').to_string()),
            whatsapp: get("CUSTOMIZE_WHATSAPP").and_then(|number| whatsapp_number(&number)),
            demo: get("CUSTOMIZE_DEMO").is_some_and(|value| value == "1"),
        }
    }

    /// Opens the records of the shop: PostgreSQL when it is set up, customize.db otherwise.
    fn open(&self) -> Result<Database, Box<dyn std::error::Error>> {
        #[cfg(not(target_os = "android"))]
        match self.database_url.as_deref() {
            Some(url) if !url.trim().is_empty() => return store::open_postgres(url),
            Some(_) => return Err("CUSTOMIZE_DATABASE_URL is empty".into()),
            None => {}
        }
        store::open(&self.data.join("customize.db"), &self.data.join("shoppers.json")).map(Database::sqlite)
    }
}

/// For an admin who forgot their own password: makes the link on the server itself.
pub fn reset_link(settings: Settings, email: &str) -> Result<String, Box<dyn std::error::Error>> {
    let db = settings.open()?;
    let mut conn = db.get()?;
    let tx = conn.transaction()?;
    let id: Option<i64> = tx
        .query_row("SELECT id FROM users WHERE email = ?1", [email.trim().to_lowercase()], |r| r.get(0))
        .optional()?;
    let (path, _) = auth::reset_link(&tx, id.ok_or_else(|| format!("There is no account with the email {email}."))?)?;
    tx.commit()?;
    Ok(settings.public_url.unwrap_or_default() + &path)
}

/// Copies everything the shop keeps into a new folder, also while it is running.
pub fn backup(settings: Settings, to: &Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(to)?;
    if settings.database_url.is_some() {
        println!("The records of this shop are in PostgreSQL: copy those with pg_dump. This copies the uploaded images.");
    } else {
        store::copy(&settings.data.join("customize.db"), &to.join("customize.db"))?;
    }
    let (from, images) = (settings.data.join("uploads"), to.join("uploads"));
    std::fs::create_dir_all(&images)?;
    if from.is_dir() {
        for image in std::fs::read_dir(from)? {
            let image = image?;
            std::fs::copy(image.path(), images.join(image.file_name()))?;
        }
    }
    Ok(())
}

/// The shop page. In a shop to try out it carries a mark, so that it never promises a delivery.
fn showroom(demo: bool) -> String {
    let page = include_str!("../index.html");
    if demo { page.replacen("<html", "<html data-demo", 1) } else { page.into() }
}

/// 0712 345 678 or +254 712 345 678, the way WhatsApp links want it: 254712345678.
fn whatsapp_number(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let number = match digits.strip_prefix('0') {
        Some(local) if !text.trim().starts_with('+') && !local.starts_with('0') => format!("254{local}"),
        _ => digits.trim_start_matches('0').to_string(),
    };
    let fits = (9..=15).contains(&number.len());
    if !fits {
        eprintln!("CUSTOMIZE_WHATSAPP is not a phone number, so the pages do not show it.");
    }
    fits.then_some(number)
}

fn router(settings: Settings) -> Result<Router, Box<dyn std::error::Error>> {
    let db = settings.open()?;
    let Settings { root, data, admin, public_url, whatsapp, demo, .. } = settings;
    auth::ensure_admin(&*db.get()?, admin)?;
    let guest_secret = visitor::guest_secret(&*db.get()?)?;
    let uploads = data.join("uploads");
    let app = Arc::new(App {
        db,
        uploads: uploads.clone(),
        guest_secret,
        https: public_url.is_some_and(|url| url.starts_with("https://")),
        limits: Default::default(),
        whatsapp,
    });
    let api = Router::new()
        .route("/api/catalog", get(catalog))
        .route("/api/activity", post(record))
        .route("/api/guest", post(visitor::claim_device))
        .route("/api/auth/signup", post(auth::signup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me).put(auth::rename))
        .route("/api/auth/reset", post(auth::reset))
        .route("/api/auth/reset/check", post(auth::check_reset))
        .route("/api/admin/shops", get(admin::list_shops).post(admin::create_shop))
        .route("/api/admin/shops/{id}", put(admin::update_shop).delete(admin::delete_shop))
        .route("/api/admin/shops/{id}/payment", put(admin::update_payment))
        .route("/api/admin/shops/{id}/products", get(admin::list_products).post(admin::create_product))
        .route("/api/admin/products/{id}", put(admin::update_product).delete(admin::delete_product))
        .route("/api/orders/mine", get(orders::mine))
        .route("/api/orders/quote", post(checkout::quote))
        .route("/api/orders/lookup", post(orders::lookup))
        .route("/api/orders/{number}/cancel", post(orders::cancel))
        .route("/api/orders/{number}/payment", post(orders::submit_code))
        .route("/api/admin/orders", get(orders::admin_list))
        .route("/api/admin/orders/{id}", get(orders::admin_get).put(orders::admin_update))
        .route("/api/admin/orders/{id}/payment", put(orders::admin_payment))
        .route("/api/admin/users", get(admin::list_users))
        .route("/api/admin/users/{id}", put(admin::update_user))
        .route("/api/admin/users/{id}/reset-link", post(admin::reset_link))
        .route("/api/admin/uploads", post(admin::upload).layer(DefaultBodyLimit::max(MAX_BODY)))
        .layer(middleware::from_fn(on_its_own_thread))
        .layer(middleware::from_fn(plain_refusals));
    let mut router = Router::new()
        .route("/", get(move || async move { Html(showroom(demo)) }))
        .merge(api)
        .route("/login", get(|| async { Redirect::to("/auth.html") }))
        .route("/signup", get(|| async { Redirect::to("/auth.html?mode=signup") }))
        .route("/admin", get(|| async { Redirect::to("/admin.html") }))
        .nest_service("/assets", ServeDir::new(root.join("assets")))
        .nest_service("/uploads", ServeDir::new(uploads));
    // Every page file is listed here and in android/app/build.gradle (packageShowroom).
    for file in ["style.css", "app.js", "api.js", "auth.html", "auth.js", "admin.html", "admin.js", "pages.css"] {
        router = router.route_service(&format!("/{file}"), ServeFile::new(root.join(file)));
    }
    Ok(router.layer(middleware::from_fn(tell_browsers)).with_state(app))
}

/// Pages and scripts are asked for again each time, which costs nothing when they are unchanged: a
/// new version of the shop reaches everybody at once. No other site may show the shop in a frame,
/// and a file is what its name says.
async fn tell_browsers(request: Request, next: Next) -> Response {
    let picture = ["/assets/", "/uploads/"].iter().any(|folder| request.uri().path().starts_with(folder));
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if !picture {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

#[cfg(not(target_os = "android"))]
pub async fn run(settings: Settings, address: SocketAddr) -> Result<(), Box<dyn std::error::Error>> {
    let router = router(settings)?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("Customize is running at http://{}", listener.local_addr()?);
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(asked_to_stop())
        .await?;
    Ok(())
}

/// Ctrl+C, or the signal that ends a program on a server. Requests that are under way get their answer.
#[cfg(not(target_os = "android"))]
async fn asked_to_stop() {
    let pressed = async { _ = tokio::signal::ctrl_c().await };
    #[cfg(unix)]
    let ended = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => _ = signal.recv().await,
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let ended = std::future::pending::<()>();
    tokio::select! { () = pressed => {}, () = ended => {} }
}

#[cfg(target_os = "android")]
mod android {
    use super::*;
    use jni::{
        JNIEnv,
        objects::{JClass, JString},
    };
    use std::sync::{Mutex, OnceLock};

    // One server per Android process, retained across Activity recreation.
    static STARTED: OnceLock<Mutex<bool>> = OnceLock::new();

    fn start(root: PathBuf, database: PathBuf) -> Result<(), String> {
        let mut started = STARTED
            .get_or_init(|| Mutex::new(false))
            .lock()
            .map_err(|e| e.to_string())?;
        if *started {
            return Ok(());
        }
        let data = database.parent().map(PathBuf::from).unwrap_or_default();
        let app = router(Settings { demo: true, ..Settings::from_env(root, data) }).map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let socket = std::net::TcpListener::bind(("127.0.0.1", 4175)).map_err(|e| e.to_string())?;
        socket.set_nonblocking(true).map_err(|e| e.to_string())?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(socket).map_err(|e| e.to_string())?
        };
        std::thread::Builder::new()
            .name("customize-server".into())
            .spawn(move || {
                if let Err(error) = runtime.block_on(async { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await }) {
                    eprintln!("Customize server stopped: {error}");
                }
            })
            .map_err(|e| e.to_string())?;
        *started = true;
        Ok(())
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_casini_customize_LocalServer_startNative(
        mut env: JNIEnv,
        _class: JClass,
        root: JString,
        database: JString,
    ) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let root: String = env.get_string(&root).map_err(|e| e.to_string())?.into();
            let database: String = env.get_string(&database).map_err(|e| e.to_string())?.into();
            start(PathBuf::from(root), PathBuf::from(database))
        }))
        .unwrap_or_else(|_| Err("Local server initialization failed".into()));
        if let Err(message) = result {
            let _ = env.throw_new("java/lang/IllegalStateException", message);
        }
    }
}

#[cfg(test)]
mod tests;
