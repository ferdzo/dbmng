-- PostgreSQL development & integration test schema for dbmng

CREATE SCHEMA IF NOT EXISTS analytics;

CREATE TABLE IF NOT EXISTS public.users (
    id SERIAL PRIMARY KEY,
    external_id UUID NOT NULL DEFAULT gen_random_uuid(),
    email VARCHAR(255) NOT NULL UNIQUE,
    full_name VARCHAR(200) NOT NULL,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    balance NUMERIC(12, 2) NOT NULL DEFAULT 0.00,
    metadata JSONB,
    avatar_hash BYTEA,
    tags TEXT[] DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_users_active_created ON public.users (is_active, created_at DESC);

CREATE TABLE IF NOT EXISTS public.orders (
    id BIGSERIAL PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,
    status VARCHAR(32) NOT NULL CHECK (status IN ('pending', 'paid', 'shipped', 'cancelled')),
    total_amount NUMERIC(12, 2) NOT NULL,
    notes TEXT,
    ordered_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_orders_user_status ON public.orders (user_id, status);

CREATE OR REPLACE VIEW public.active_user_orders AS
SELECT
    u.id AS user_id,
    u.email,
    u.full_name,
    COUNT(o.id) AS order_count,
    COALESCE(SUM(o.total_amount), 0) AS total_spent
FROM public.users u
LEFT JOIN public.orders o ON o.user_id = u.id
WHERE u.is_active = TRUE
GROUP BY u.id, u.email, u.full_name;

CREATE TABLE IF NOT EXISTS analytics.daily_metrics (
    metric_date DATE PRIMARY KEY,
    active_users INTEGER NOT NULL,
    revenue NUMERIC(14, 2) NOT NULL,
    conversion_rate DOUBLE PRECISION NOT NULL
);

CREATE OR REPLACE FUNCTION public.calculate_user_lifetime_value(p_user_id INTEGER)
RETURNS NUMERIC AS $$
    SELECT COALESCE(SUM(total_amount), 0.00)
    FROM public.orders
    WHERE user_id = p_user_id AND status IN ('paid', 'shipped');
$$ LANGUAGE SQL STABLE;

INSERT INTO public.users (email, full_name, is_active, balance, metadata, avatar_hash, tags)
VALUES
    ('alice@example.com', 'Alice Johnson', TRUE, 1250.50, '{"plan": "pro", "region": "eu-west"}', E'\\xDEADBEEF', ARRAY['admin', 'beta']),
    ('bob@example.com', 'Bob Smith', TRUE, 420.00, '{"plan": "starter"}', NULL, ARRAY['customer']),
    ('carol@example.com', 'Carol Williams', FALSE, 0.00, NULL, E'\\x01020304', ARRAY['churned']),
    ('dave@example.com', 'Dave Brown', TRUE, 9876.54, '{"plan": "enterprise", "seats": 25}', NULL, ARRAY['enterprise', 'vip'])
ON CONFLICT (email) DO NOTHING;

INSERT INTO public.orders (user_id, status, total_amount, notes)
VALUES
    (1, 'paid', 199.99, 'Annual subscription'),
    (1, 'shipped', 49.50, 'Add-on pack'),
    (2, 'pending', 29.00, NULL),
    (4, 'paid', 2400.00, 'Enterprise license');

INSERT INTO analytics.daily_metrics (metric_date, active_users, revenue, conversion_rate)
VALUES
    ('2026-11-01', 120, 4500.00, 0.045),
    ('2026-11-02', 135, 5120.75, 0.052),
    ('2026-11-03', 142, 4890.25, 0.048)
ON CONFLICT (metric_date) DO NOTHING;
