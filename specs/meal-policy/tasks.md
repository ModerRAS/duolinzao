# 实施计划

- [x] 1. 迁移 `0007_meal_policy.sql`：`canteen` 增三餐开饭时刻与提前分钟数（NULL = 跟随全局），DROP 只写不读的 `meal_day_lock`；导出 `canteens.json` 补四列
- _需求: 需求 1、需求 5_

- [x] 2. 配置换轨：`schedule.lock_time` 换成 `lock_lead_minutes`（必填，0–10080），`breakfast_after / lunch_after / dinner_after` 保留为全局默认开饭时刻；同步 `config.example.toml`、`config.docker.example.toml`、`deploy/*.toml`、`scripts/e2e.sh`
- _需求: 需求 2_

- [x] 3. `domain::MealPolicy`（`serve_at` / `lock_deadline` / `is_locked` / `service_started`）与 `ops::policy` 的 `PolicySet`（逐字段回退到全局默认），单测覆盖三餐独立、跨日提前量、0 提前量
- _需求: 需求 3_

- [x] 4. 改造全部判定点与落锁：`persist_locks(date)` 两条 SQL 按行判；`generate_range` 逐 slot 判并把被跳过的日期回给调用方（`locked_days`）；`put_meal` 双闸（迁出 / 迁入）；`headcount`、`/api/admin/meals` 出 `slots_locked`
- _需求: 需求 3、需求 5_

- [x] 5. 新增 `GET|PUT /api/canteens/:id/meal-policy`（含未来 14 天截止预览），审计 `canteen_meal_policy_update`；食堂列表与导出带上策略
- _需求: 需求 1、需求 4_

- [x] 6. `/api/me/home`、`/api/me/meals` 逐餐补 `serve_at` / `lock_deadline`，保留 `locked`（整天全锁）与 `locked_dates` 兼容语义
- _需求: 需求 4、需求 5_

- [x] 7. 前端：员工端按餐闸 `slotLocked`、保存班制提示被跳过的日期、本周报餐显示所选食堂的提前量；人数总览按餐显示锁定；新增横屏「报餐截止」页与导航
- _需求: 需求 1、需求 4、需求 5_

- [ ] 8. 补接口测试与 e2e（播种确定策略、去掉对 09:00 的依赖）、重算压测切片；接口集成测试需要本地 Postgres，本轮未跑
- _需求: 需求 1、需求 2、需求 3、需求 4、需求 5_
