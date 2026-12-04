-- MySQL development & integration test schema for dbmng

CREATE DATABASE IF NOT EXISTS dbmng_analytics;
GRANT ALL PRIVILEGES ON dbmng_analytics.* TO 'dbmng'@'%';
FLUSH PRIVILEGES;

USE dbmng_dev;

CREATE TABLE IF NOT EXISTS users (
    id INT AUTO_INCREMENT PRIMARY KEY,
    email VARCHAR(255) NOT NULL UNIQUE,
    full_name VARCHAR(200) NOT NULL,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    balance DECIMAL(12, 2) NOT NULL DEFAULT 0.00,
    metadata JSON NULL,
    avatar_hash VARBINARY(32) NULL,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    INDEX idx_users_active_created (is_active, created_at)
) ENGINE=InnoDB;

CREATE TABLE IF NOT EXISTS orders (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    user_id INT NOT NULL,
    status ENUM('pending', 'paid', 'shipped', 'cancelled') NOT NULL DEFAULT 'pending',
    total_amount DECIMAL(12, 2) NOT NULL,
    notes TEXT NULL,
    ordered_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT fk_orders_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    INDEX idx_orders_user_status (user_id, status)
) ENGINE=InnoDB;

CREATE OR REPLACE VIEW active_user_orders AS
SELECT
    u.id AS user_id,
    u.email,
    u.full_name,
    COUNT(o.id) AS order_count,
    COALESCE(SUM(o.total_amount), 0) AS total_spent
FROM users u
LEFT JOIN orders o ON o.user_id = u.id
WHERE u.is_active = TRUE
GROUP BY u.id, u.email, u.full_name;

DELIMITER //
CREATE FUNCTION calculate_user_lifetime_value(p_user_id INT)
RETURNS DECIMAL(12, 2)
DETERMINISTIC
READS SQL DATA
BEGIN
    DECLARE v_total DECIMAL(12, 2);
    SELECT COALESCE(SUM(total_amount), 0.00) INTO v_total
    FROM orders
    WHERE user_id = p_user_id AND status IN ('paid', 'shipped');
    RETURN v_total;
END //
DELIMITER ;

INSERT IGNORE INTO users (email, full_name, is_active, balance, metadata, avatar_hash)
VALUES
    ('alice@example.com', 'Alice Johnson', TRUE, 1250.50, '{"plan": "pro", "region": "eu-west"}', UNHEX('DEADBEEF')),
    ('bob@example.com', 'Bob Smith', TRUE, 420.00, '{"plan": "starter"}', NULL),
    ('carol@example.com', 'Carol Williams', FALSE, 0.00, NULL, UNHEX('01020304')),
    ('dave@example.com', 'Dave Brown', TRUE, 9876.54, '{"plan": "enterprise", "seats": 25}', NULL);

INSERT INTO orders (user_id, status, total_amount, notes)
VALUES
    (1, 'paid', 199.99, 'Annual subscription'),
    (1, 'shipped', 49.50, 'Add-on pack'),
    (2, 'pending', 29.00, NULL),
    (4, 'paid', 2400.00, 'Enterprise license');

USE dbmng_analytics;

CREATE TABLE IF NOT EXISTS daily_metrics (
    metric_date DATE PRIMARY KEY,
    active_users INT NOT NULL,
    revenue DECIMAL(14, 2) NOT NULL,
    conversion_rate DOUBLE NOT NULL
) ENGINE=InnoDB;

INSERT IGNORE INTO daily_metrics (metric_date, active_users, revenue, conversion_rate)
VALUES
    ('2026-11-01', 120, 4500.00, 0.045),
    ('2026-11-02', 135, 5120.75, 0.052),
    ('2026-11-03', 142, 4890.25, 0.048);
