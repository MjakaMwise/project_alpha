use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post, put},
};
use crate::database::{Connection, Database, Lease};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
use tower_http::services::{ServeDir, ServeFile};

mod database;
mod admin;
mod auth;
mod orders;
mod store;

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
    amount: u32,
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
    // Failed logins per email address: (count, first failure), for basic rate limiting.
    login_failures: Mutex<HashMap<String, (u32, Instant)>>,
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
    DemoOrder {
        product_id: String,
        order_id: String,
        // Checkout details for order tracking. Older clients leave them out.
        #[serde(default)]
        delivery: Option<orders::Delivery>,
    },
    CartOrder {
        items: Vec<OrderItem>,
        order_id: String,
        #[serde(default)]
        delivery: Option<orders::Delivery>,
    },
}

impl App {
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

fn valid_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Signed-in shoppers keep their activity under their account instead of the device id.
fn user_key(user_id: i64) -> String {
    format!("user-{user_id}")
}

fn catalog_view(catalog: &[Product], shopper: &Shopper) -> Json<Value> {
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
    Json(json!({
        "products": products,
        "saved": shopper.saved,
        "orders": shopper.orders,
        "personalized": personalized,
        "top_tag": top_tag
    }))
}

fn product<'a>(catalog: &'a [Product], id: &str) -> Result<&'a Product, ApiError> {
    catalog
        .iter()
        .find(|product| product.id == id)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Product unavailable."))
}

fn apply(app: &[Product], shopper: &mut Shopper, interaction: Interaction) -> Result<(), ApiError> {
    match interaction {
        Interaction::Preview { product_id } => {
            product(app, &product_id)?;
            let previews = shopper.previews.entry(product_id).or_default();
            *previews = (*previews + 1).min(3);
        }
        Interaction::Save { product_id, saved } => {
            product(app, &product_id)?;
            if saved {
                shopper.saved.insert(product_id);
            } else {
                shopper.saved.remove(&product_id);
            }
        }
        Interaction::DemoOrder {
            product_id,
            order_id,
            ..
        } => {
            let price = product(app, &product_id)?.price;
            if !valid_id(&order_id) {
                return Err(error(StatusCode::BAD_REQUEST, "Invalid order reference."));
            }
            if let Some(existing) = shopper.orders.iter().find(|order| order.id == order_id) {
                if existing.product_id != product_id || !existing.items.is_empty() {
                    return Err(error(StatusCode::CONFLICT, "Order reference already used."));
                }
            } else {
                shopper.orders.push(Order {
                    id: order_id,
                    product_id,
                    amount: price,
                    items: Vec::new(),
                });
            }
        }
        Interaction::CartOrder { items, order_id, .. } => {
            if !valid_id(&order_id) {
                return Err(error(StatusCode::BAD_REQUEST, "Invalid order reference."));
            }
            if items.is_empty() || items.len() > 20 {
                return Err(error(StatusCode::BAD_REQUEST, "Your cart is empty."));
            }
            // Merge repeated lines so the same cart always produces the same order.
            let mut merged: Vec<OrderItem> = Vec::new();
            for item in items {
                if !(1..=99).contains(&item.quantity) {
                    return Err(error(StatusCode::BAD_REQUEST, "Invalid quantity."));
                }
                product(app, &item.product_id)?;
                match merged.iter_mut().find(|line| line.product_id == item.product_id) {
                    Some(line) => line.quantity += item.quantity,
                    None => merged.push(item),
                }
            }
            if let Some(existing) = shopper.orders.iter().find(|order| order.id == order_id) {
                if existing.items != merged {
                    return Err(error(StatusCode::CONFLICT, "Order reference already used."));
                }
            } else {
                let mut amount = 0;
                for line in &merged {
                    amount += product(app, &line.product_id)?.price * line.quantity;
                }
                shopper.orders.push(Order {
                    id: order_id,
                    product_id: merged[0].product_id.clone(),
                    amount,
                    items: merged,
                });
            }
        }
    }
    Ok(())
}

/// The products and activity record for this request: the account's when signed in, else the device's.
fn shopper_context(conn: &Connection, headers: &HeaderMap, id: &str) -> Result<(Vec<Product>, String), ApiError> {
    if !valid_id(id) {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid session."));
    }
    let key = match auth::session_user(conn, headers)? {
        Some(user) => user_key(user.id),
        None => id.to_string(),
    };
    Ok((store::active_products(conn).map_err(auth::db_error)?, key))
}

async fn catalog(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let conn = app.conn()?;
    let (products, key) = shopper_context(&conn, &headers, &id)?;
    let shopper = store::load_shopper(&conn, &key).map_err(auth::db_error)?;
    Ok(catalog_view(&products, &shopper))
}

async fn record(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(interaction): Json<Interaction>,
) -> Result<Json<Value>, ApiError> {
    let mut db = app.conn()?;
    let conn = db.transaction().map_err(auth::db_error)?;
    let (products, key) = shopper_context(&conn, &headers, &id)?;
    // Two requests from one shopper must not overwrite each other's changes.
    conn.take_turns(&key).map_err(auth::db_error)?;
    // Checkout details are checked before anything is saved.
    let checkout = match &interaction {
        Interaction::DemoOrder { order_id, delivery, .. } | Interaction::CartOrder { order_id, delivery, .. } => Some((
            order_id.clone(),
            match delivery {
                Some(details) => details.validated()?,
                None => orders::Delivery::default(),
            },
        )),
        _ => None,
    };
    // Changes are only written once the whole interaction is valid.
    let mut shopper = store::load_shopper(&conn, &key).map_err(auth::db_error)?;
    apply(&products, &mut shopper, interaction)?;
    let saved = store::save_shopper(&conn, &key, &shopper).and_then(|()| match &checkout {
        Some((order_ref, delivery)) => orders::record_checkout(&conn, &key, &shopper, order_ref, delivery),
        None => Ok(()),
    });
    saved.map_err(|cause| {
        eprintln!("Could not persist shopper history: {cause}");
        error(StatusCode::INTERNAL_SERVER_ERROR, "Could not save your activity. Try again.")
    })?;
    conn.commit().map_err(auth::db_error)?;
    Ok(catalog_view(&products, &shopper))
}

/// `legacy_json` is the old shoppers.json path. The database lives next to it as customize.db,
/// and uploaded product images in uploads/.
fn router_with_database(
    root: PathBuf,
    legacy_json: PathBuf,
    admin: Option<(String, String)>,
    database_url: Option<&str>,
) -> Result<Router, Box<dyn std::error::Error>> {
    let data = legacy_json.parent().map(PathBuf::from).unwrap_or_default();
    let local = || store::open(&data.join("customize.db"), &legacy_json).map(Database::sqlite);
    #[cfg(not(target_os = "android"))]
    let db = match database_url {
        Some(url) if !url.trim().is_empty() => store::open_postgres(url)?,
        Some(_) => return Err("CUSTOMIZE_DATABASE_URL is empty".into()),
        None => local()?,
    };
    #[cfg(target_os = "android")]
    let db = { let _ = database_url; local()? };
    auth::ensure_admin(&*db.get()?, admin)?;
    let uploads = data.join("uploads");
    let app = Arc::new(App {
        db,
        uploads: uploads.clone(),
        login_failures: Mutex::new(HashMap::new()),
    });
    let api = Router::new()
        .route("/api/catalog/{id}", get(catalog))
        .route("/api/activity/{id}", post(record))
        .route("/api/auth/signup", post(auth::signup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        .route("/api/admin/shops", get(admin::list_shops).post(admin::create_shop))
        .route("/api/admin/shops/{id}", put(admin::update_shop).delete(admin::delete_shop))
        .route("/api/admin/shops/{id}/products", get(admin::list_products).post(admin::create_product))
        .route("/api/admin/products/{id}", put(admin::update_product).delete(admin::delete_product))
        .route("/api/orders/mine/{shopper}", get(orders::mine))
        .route("/api/orders/lookup", post(orders::lookup))
        .route("/api/orders/{number}/cancel", post(orders::cancel))
        .route("/api/admin/orders", get(orders::admin_list))
        .route("/api/admin/orders/{id}", get(orders::admin_get).put(orders::admin_update))
        .route("/api/admin/users", get(admin::list_users))
        .route("/api/admin/users/{id}", put(admin::update_user))
        .route("/api/admin/uploads", post(admin::upload).layer(DefaultBodyLimit::max(MAX_BODY)))
        .layer(middleware::from_fn(on_its_own_thread));
    let mut router = Router::new()
        .route(
            "/",
            get(|| async { axum::response::Html(include_str!("../index.html")) }),
        )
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
    Ok(router.with_state(app))
}

fn router(root: PathBuf, legacy_json: PathBuf) -> Result<Router, Box<dyn std::error::Error>> {
    let admin = match (
        std::env::var("CUSTOMIZE_ADMIN_EMAIL"),
        std::env::var("CUSTOMIZE_ADMIN_PASSWORD"),
    ) {
        (Ok(email), Ok(password)) if !email.is_empty() && !password.is_empty() => Some((email, password)),
        _ => None,
    };
    let database_url = std::env::var("CUSTOMIZE_DATABASE_URL").ok();
    router_with_database(root, legacy_json, admin, database_url.as_deref())
}

pub async fn run(
    root: PathBuf,
    database: PathBuf,
    port: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let router = router(root, database)?;
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    println!("Customize is running at http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}


#[cfg(target_os = "android")]
mod android {
    use super::*;
    use jni::{
        JNIEnv,
        objects::{JClass, JString},
    };
    use std::sync::OnceLock;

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
        let app = router(root, database).map_err(|e| e.to_string())?;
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
                if let Err(error) = runtime.block_on(async { axum::serve(listener, app).await }) {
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
