# Customize

A shop for indoor plants, flowers and vases in Kenya. Customers place the products into a photo of their own room, at their real size, and order everything at once.

The server is written in Rust (Axum) and keeps its records in one SQLite file, or in PostgreSQL. The pages are plain HTML, CSS and JavaScript. There is also an Android app.

## Start it on your computer

You need [Rust](https://rustup.rs). From this folder:

```sh
cp .env.example .env   # write an email and a password for the first admin into it
./dev.sh -w            # starts the server and opens http://localhost:4173
```

`cargo run` starts the server without opening the browser. The first start takes a few minutes. The shop begins with the products of the shop **CASINI** from `src/catalog.json`.

- The shop: http://localhost:4173
- Log in or create an account: http://localhost:4173/login
- For shop owners and admins: http://localhost:4173/admin

These settings come from the environment or from `.env`:

| Setting | What it does |
| --- | --- |
| `CUSTOMIZE_ADMIN_EMAIL`, `CUSTOMIZE_ADMIN_PASSWORD` | Create the first admin when there is none. An account that already has this email becomes the admin, with this password. |
| `CUSTOMIZE_WHATSAPP` | WhatsApp number of the shop, for questions and forgotten passwords. Without it, the pages show no contact. |
| `CUSTOMIZE_DATA` | Folder for `customize.db` and uploaded pictures. Default: `data`. |
| `CUSTOMIZE_DATABASE_URL` | PostgreSQL instead of `customize.db`, see [supabase/README.md](supabase/README.md). |
| `CUSTOMIZE_PUBLIC_URL` | The address customers use, for example `https://shop.example.com`. With https, cookies are only sent over https. |
| `CUSTOMIZE_HOST`, `PORT` | Where the server listens. Default: `127.0.0.1` and `4173`. |
| `CUSTOMIZE_DOMAIN` | The address without `https://`. Only for `docker compose`. |
| `CUSTOMIZE_DEMO` | `1` marks the shop as a try-out: the pages say that nobody receives the orders. |

## Put it online

You need a small Linux server with [Docker](https://docs.docker.com/engine/install/), and a domain name that points to it. Ports 80 and 443 must be open.

```sh
git clone <address of this repository> /srv/customize && cd /srv/customize
cp .env.example .env   # fill in the domain and the first admin
docker compose up -d --build
```

The first build takes several minutes and fits into 1 GB of free memory. Then the shop is at `https://your-domain`; Caddy gets and renews the certificate by itself.

- **Update:** `git pull && docker compose up -d --build`. The data file is brought up to date by itself.
- **Before the first customer:** log in at `/admin`, open **Payment** of each shop and choose how customers pay and what delivery costs. A new shop takes payment on delivery only. Then check prices and stock under **Products**.
- **Backup:** `scripts/backup.sh` copies the data of the running shop into `backups/` and removes copies older than 30 days. Let cron run it every night, and copy the folder to another machine: it holds customer data.
- **Restore:** `scripts/restore.sh backups/<file>`, also on a new server after the three steps above.
- **An admin who forgot the password:** `docker compose exec shop customize reset-link you@example.com` prints a link for a new one. On your own computer: `cargo run -- reset-link you@example.com`.
- **What the server says:** `docker compose logs shop`

Another web server works too. Set `CUSTOMIZE_PUBLIC_URL`, pass requests on to port 4173 and add the headers `X-Forwarded-For` and `X-Forwarded-Proto`.

## How the shop works

**Orders.** Prices, stock and totals always come from the server. A cart with products of several shops becomes one order for each shop, with a number such as `CU-000012`. An order goes from placed to confirmed, preparing, out for delivery and delivered, or it is cancelled. Customers can cancel until the shop confirms.

**Stock.** A product with a number in stock is counted: placing an order takes the pieces, cancelling puts them back, and the last piece goes to one customer. Products without a number are always for sale.

**Payment.** Each shop chooses M-Pesa (its till or paybill number), payment on delivery, or both. The customer pays the shop directly and enters the code from the M-Pesa message; the shop compares it with the money it received and marks the order as paid. A cancelled order that was paid shows that a refund is due. A shop can set a fixed delivery cost; without one, shop and customer agree on it.

**Customers.** Nobody needs an account to order. Guests are recognised by a cookie, and find an order on any device with its number and the phone number from the checkout. What they saved and ordered moves into their account when they sign up or log in.

**Roles.** Both work at `/admin`. Admins manage every shop, all orders and the users. A shop owner manages the products, orders and payment settings of their own shops and sees nothing of the others. An admin makes someone a shop owner by choosing them as the owner of a shop.

**Passwords.** There is no mail service. An admin makes a link for a new password in the user list and sends it to the person, for example by WhatsApp. It works once, within 24 hours. Make sure you know who is asking: whoever opens the link gets into the account.

**Walkthrough.** The guided tour ends with a practice order: everything is checked, nothing is ordered.

## Try it

1. Open **Shop** and tap the heart on products you like. After a few saves, "Picked for you" explains why some come first.
2. Open a product and tap **See it in your space**. Choose a sample space, or **Record a space** with up to four photos or one panorama.
3. Tap the photo to place the product. Tap a placed product to resize, copy, move, swap or remove it.
4. Tap **Set scale**, tap both ends of something whose length you know, and enter its length. Products then have their real size.
5. **Add all to cart**, then **Check out**. The order appears under **Account › My orders**, and in the shop at `/admin` under **Orders**.

Photos of rooms and the cart stay on the device of the customer.

## API

Everything is JSON. Errors look like `{"error": "What happened and what to do"}`.

| Request | Who | What it does |
| --- | --- | --- |
| `GET /api/catalog` | everyone | Products, best match first, with saved products |
| `POST /api/activity` | everyone | `kind`: `preview`, `save`, or `cart_order` to order |
| `POST /api/orders/quote` | everyone | What a cart costs, for each shop, and how to pay |
| `GET /api/orders/mine` | everyone | Orders of this guest or account |
| `POST /api/orders/lookup` | everyone | An order by number and phone |
| `POST /api/orders/{number}/payment`, `/cancel` | customer | Hand in an M-Pesa code, cancel |
| `POST /api/auth/signup`, `/login`, `/logout`, `/reset`; `GET`, `PUT /api/auth/me` | everyone | Accounts, change the name |
| `GET /api/admin/shops`; `PUT /api/admin/shops/{id}/payment` | shop owner, admin | Shops, payment settings |
| `GET`, `POST /api/admin/shops/{id}/products`; `PUT`, `DELETE /api/admin/products/{id}`; `POST /api/admin/uploads` | shop owner, admin | Products and their pictures |
| `GET /api/admin/orders`; `GET`, `PUT /api/admin/orders/{id}`; `PUT /api/admin/orders/{id}/payment` | shop owner, admin | Orders and their payment |
| `POST /api/admin/shops`; `PUT`, `DELETE /api/admin/shops/{id}` | admin | Create, change, delete shops |
| `GET /api/admin/users`; `PUT /api/admin/users/{id}`; `POST /api/admin/users/{id}/reset-link` | admin | Roles, links for a new password |

## Test

`cargo test` tests the rules above over HTTP, each time with a new data file. The same tests run on PostgreSQL, see [supabase/README.md](supabase/README.md).

The folder `tests` tests the pages in a browser, at the width of a computer and of a phone: ordering, paying and finding orders as a guest and with an account, and the work of shop owners and admins. It needs Node.js 22 and starts its own server with new data:

```sh
cd tests
npm ci && npx playwright install chromium
npm test
```

## Android

The app shows your shop: products, accounts and orders are the same as on the web. Give the build the address of the shop:

```sh
CUSTOMIZE_SHOP_URL=https://shop.example.com ./dev.sh -a   # builds, installs and starts it on a phone or an emulator
```

For this you need Android Studio. `./gradlew :app:assembleDebug` in the folder `android`, with the same setting, only builds the app: `android/app/build/outputs/apk/debug/app-debug.apk`. It runs from Android 8.0.

**Without the address** the app is a try-out. It holds the pages and a small server of its own, works without internet, and the shop pages say that no shop receives the orders. This build also needs Rust and the NDK **30.0.16248370** (it expects Linux x86_64), and once:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
```

A release for customers is signed with your own key, which never belongs in this repository. Put the key at `android/customize.keystore`, or name another place in `CUSTOMIZE_KEYSTORE`, and give its password:

```sh
cd android
CUSTOMIZE_SHOP_URL=https://shop.example.com CUSTOMIZE_KEYSTORE_PASSWORD='...' ./gradlew :app:assembleRelease
```

`CUSTOMIZE_KEY_ALIAS` (default `customize`) and `CUSTOMIZE_KEY_PASSWORD` (default: the same password) are only needed when they differ. Without a password the release is built unsigned.
