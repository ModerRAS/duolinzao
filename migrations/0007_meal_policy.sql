-- 报餐锁定改成「开饭前 N 分钟」：每食堂可覆盖三餐开饭时刻与提前量，
-- 列为 NULL 表示跟随 config 里的全局默认（breakfast_after / lunch_after / dinner_after / lock_lead_minutes）。
ALTER TABLE canteen
    ADD COLUMN breakfast_at TIME,
    ADD COLUMN lunch_at TIME,
    ADD COLUMN dinner_at TIME,
    ADD COLUMN lock_lead_minutes INTEGER
        CHECK (lock_lead_minutes IS NULL OR lock_lead_minutes BETWEEN 0 AND 10080);

-- 旧模型按「日期」写一次整日锁，仓库内只写不读；新模型按 (食堂, 日期, 餐次) 判定，
-- 不可逆的凭据是 meal_order.locked_at，这张表没有读者，直接删。
DROP TABLE IF EXISTS meal_day_lock;
