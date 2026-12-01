-- 报餐锁定改成「开饭前 N 分钟」：每食堂可覆盖三餐开饭时刻与提前量，
-- 列为 NULL 表示跟随 config 里的全局默认（breakfast_after / lunch_after / dinner_after / lock_lead_minutes）。
ALTER TABLE canteen
    ADD COLUMN breakfast_at TIME,
    ADD COLUMN lunch_at TIME,
    ADD COLUMN dinner_at TIME,
    ADD COLUMN lock_lead_minutes INTEGER
        CHECK (lock_lead_minutes IS NULL OR lock_lead_minutes BETWEEN 0 AND 10080);

-- 旧模型按「日期」写一次整日锁，仓库内只写不读；新模型按 (食堂, 日期, 餐次) 判定，
-- 不可逆的凭据是 meal_order.locked_at，所以新代码不再碰这张表。
-- 但这一版先保留它：滚动更新期间旧实例还在往这里写，回滚到旧镜像也要能起来。
-- 等下一个版本（回滚窗口过去）再删。
