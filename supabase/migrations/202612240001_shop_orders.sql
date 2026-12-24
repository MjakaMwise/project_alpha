-- Stock, one order per shop, payment by till, paybill or on delivery, and password reset links.
-- Apply after 202611160001_initial.sql with a database-owner connection. A second time does no harm.
-- src/store.rs makes the same changes to a customize.db file by itself.
BEGIN;
SET LOCAL search_path TO customize;

-- No number means that this product is not counted.
ALTER TABLE products ADD COLUMN IF NOT EXISTS stock BIGINT CHECK (stock >= 0);

ALTER TABLE shops ADD COLUMN IF NOT EXISTS mpesa_kind TEXT NOT NULL DEFAULT '' CHECK (mpesa_kind IN ('', 'till', 'paybill'));
ALTER TABLE shops ADD COLUMN IF NOT EXISTS mpesa_number TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN IF NOT EXISTS mpesa_account TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN IF NOT EXISTS mpesa_name TEXT NOT NULL DEFAULT '';
ALTER TABLE shops ADD COLUMN IF NOT EXISTS pay_on_delivery BIGINT NOT NULL DEFAULT 1 CHECK (pay_on_delivery IN (0, 1));
-- No fee means that the shop agrees the delivery cost with the customer.
ALTER TABLE shops ADD COLUMN IF NOT EXISTS delivery_fee BIGINT CHECK (delivery_fee >= 0);

ALTER TABLE orders ADD COLUMN IF NOT EXISTS shop_id BIGINT REFERENCES shops(id) ON DELETE SET NULL;
-- Orders placed together, one for each shop, share this reference.
ALTER TABLE orders ADD COLUMN IF NOT EXISTS checkout TEXT NOT NULL DEFAULT '';
ALTER TABLE orders ADD COLUMN IF NOT EXISTS delivery_fee BIGINT;
ALTER TABLE orders ADD COLUMN IF NOT EXISTS payment_method TEXT NOT NULL DEFAULT '' CHECK (payment_method IN ('', 'mpesa', 'on_delivery'));
ALTER TABLE orders ADD COLUMN IF NOT EXISTS payment_status TEXT NOT NULL DEFAULT '' CHECK (payment_status IN ('', 'unpaid', 'submitted', 'paid', 'refund_due', 'refunded'));
ALTER TABLE orders ADD COLUMN IF NOT EXISTS mpesa_code TEXT NOT NULL DEFAULT '';
-- How many pieces this line took from the stock; they go back when the order is cancelled.
ALTER TABLE order_items ADD COLUMN IF NOT EXISTS stock_taken BIGINT NOT NULL DEFAULT 0;
ALTER TABLE order_events ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'status' CHECK (kind IN ('status', 'payment'));

CREATE TABLE IF NOT EXISTS password_resets (
    token_hash TEXT PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS orders_shop_id ON orders (shop_id, status);
CREATE INDEX IF NOT EXISTS orders_checkout ON orders (shopper_key, checkout);
-- One M-Pesa payment settles one order.
CREATE UNIQUE INDEX IF NOT EXISTS orders_mpesa_code ON orders (mpesa_code) WHERE mpesa_code <> '';
CREATE INDEX IF NOT EXISTS password_resets_user_id ON password_resets (user_id);

-- Earlier orders: an account keeps the orders of its own record, and an order with products of one
-- single shop belongs to that shop. The rest stays with the admins.
UPDATE orders SET checkout = ref WHERE checkout = '';
UPDATE orders SET user_id = NULL WHERE user_id IS NOT NULL AND shopper_key <> 'user-' || user_id;
UPDATE orders SET shop_id = (SELECT MIN(i.shop_id) FROM order_items i WHERE i.order_id = orders.id)
 WHERE shop_id IS NULL
   AND (SELECT COUNT(DISTINCT COALESCE(i.shop_id, -1)) FROM order_items i WHERE i.order_id = orders.id) = 1
   AND EXISTS (SELECT 1 FROM shops s JOIN order_items i ON i.shop_id = s.id WHERE i.order_id = orders.id);

ALTER TABLE password_resets ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON TABLE password_resets FROM PUBLIC;
DO $$
DECLARE item text;
BEGIN
    FOR item IN SELECT rolname FROM pg_roles WHERE rolname IN ('anon', 'authenticated') LOOP
        EXECUTE format('REVOKE ALL ON TABLE customize.password_resets FROM %I', item);
    END LOOP;
END $$;
COMMIT;
