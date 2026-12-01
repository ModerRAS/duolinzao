> **实现状态（2026-12-01）**：已实现并合入 `feat/meal-policy`。落地时对早期草案做了三处简化，以代码为准：
>
> 1. 全局默认留在 `config.toml`（`breakfast_after / lunch_after / dinner_after` 即开饭时刻，新增 `lock_lead_minutes`），**不再存 `app_setting`、不加总管「全局默认」页**；食堂覆盖写在 `canteen` 表的四列上，NULL 即跟随全局。总管理要改默认就改配置文件重发。
> 2. 不再新增落锁表：`meal_day_lock` 直接 DROP，不可逆凭据就是已有的 `meal_order.locked_at`；落锁由 `persist_locks(date)` 两条 SQL 按行判。
> 3. 评分窗与供应冻结**跟着开饭时刻走**（同一字段），所以没有「评分窗保持不动」这一说——开饭时刻本来就是它们的起算点。
>
> 权限：食堂用 `menu.write` + 食堂范围改本食堂，`GET` 允许 `menu.read / optimizer.read / meal.admin_override`。接口 `GET|PUT /api/canteens/:id/meal-policy`。前端新增横屏「报餐截止」页。

# 报餐锁定与开饭时刻改造方案（每食堂可配）

> 状态：**待评审**（本文只是方案，尚未实现）。
> 落地后需同步：[docs/requirements-phase1.md](requirements-phase1.md) §4.3、[specs/phase1/design.md](../specs/phase1/design.md) §5/§6、[AGENTS.md](../AGENTS.md) 的「截止」一行，以及 `docs/diagrams/` 下 4 张图。

> **实现状态（2026-12-01）**：已实现并进入 PR #58，CI 全绿。与草案的差异见 `specs/meal-policy/design.md` 顶部：全局默认留在 config（不落 `app_setting`）、不新增落锁表（直接 DROP `meal_day_lock`）、评分窗跟着开饭时刻走。部署默认提前量 240 分钟（4 小时）。旧配置里的 `lock_time` 仍被接受：服务端按早餐开饭时刻换算一次并告警，升级当次不必改挂载配置。

## 0. 一句话结论

把「全局一个截止钟点、前一天 09:00 一次锁三餐」改成「**每个食堂给三餐各设开饭时刻 + 提前多少分钟锁**」，判定键从「日期」升级为「**(食堂, 日期, 餐次)**」，员工端按餐显示截止时刻；总管理保留一套全局默认值给未设的食堂兜底。

## 1. 为什么改

生产与预发都是 `schedule.lock_time = "09:00"`（[deploy/config.toml:26](../deploy/config.toml)、[deploy/config.staging.toml:29](../deploy/config.staging.toml)），语义是「**前一天** 09:00 锁次日三餐」。于是：

- 晚饭 17:30 开饭，实际提前约 **32.5 小时**锁单，远早于「前一天晚上」的直觉；
- 9:00 这个值更像把「晚上九点」写成了「早上九点」；
- 食堂各有各的开饭时间，一把尺子量所有食堂本身不合理。

## 2. 目标 / 非目标

**目标**

1. 每个食堂可设三餐开饭时刻（北京时间 `HH:MM`）与提前锁定分钟数；
2. 锁**按餐次各自判定**：早饭锁了，午饭晚饭可能还开着；
3. 员工端能看到「本餐 X 点开饭，Y 前可改」；
4. 总管理可改一套全局默认，未单独设的食堂自动继承；
5. 改动写审计；**已经落锁的餐不会因为之后调参而重新开放**。

**非目标（本次一律不做）**

- 选菜优化 / 周排菜的冻结语义（[docs/requirements-phase1.md:148](requirements-phase1.md)、[specs/phase1/design.md:168](../specs/phase1/design.md) 明确「不是报餐截止那把锁」）；
- 节假日、按日期例外、按菜品例外；
- 新增权限码（沿用 `menu.write` 与 `system.super`）；
- 评分窗语义改造（见决策点 6）。

## 3. 现状盘点

| 位置 | 作用 |
| --- | --- |
| [src/config.rs:46](../src/config.rs)、[:127](../src/config.rs) | `schedule.lock_time` 必填，无代码默认值，`REPLACE_ME` 视为缺项并拒绝启动 |
| [src/domain.rs:44-51](../src/domain.rs) | `lock_deadline = 上海时间(meal_date − 1 天, lock_time)`；`meal_is_locked = now ≥ deadline` |
| [src/ops/meal.rs:174,238,314,334,384,409,463,663,685,784,930,1046](../src/ops/meal.rs) | 12 处读取 `meal_is_locked` |
| [src/ops/catalog.rs:781](../src/ops/catalog.rs) | 人数总览的 `locked` |
| [src/ops/meal.rs:782-803](../src/ops/meal.rs) | `persist_lock_if_needed(date)`：写 `meal_day_lock` **并** `UPDATE meal_order … WHERE meal_date = $1`——不区分食堂、不区分餐次 |
| [migrations/0001_init.sql:148-151](../migrations/0001_init.sql) | `meal_day_lock(meal_date PRIMARY KEY)`；仓库内**只写不读**（无查询、不导出），可直接 DROP |
| [src/main.rs:35](../src/main.rs) + [meal.rs:609-614](../src/ops/meal.rs) | 维护任务每轮对 today−1 … today+2 落锁 |
| [web/src/pages/EmployeePage.vue:687,693,721](../web/src/pages/EmployeePage.vue) | 「锁定时间一到，次日三餐一起锁定」；`dayLocked(day)`（:532-533）= `locked_dates` 命中 **或** 任一餐已锁，整日闸 |
| [web/src/pages/OverviewPage.vue:40,59](../web/src/pages/OverviewPage.vue) | 「该日三餐已锁定（一次锁定）」 |
| [clients/android/…/Models.kt:154](../clients/android/app/src/main/java/com/duolinzao/app/api/Models.kt) | `MealList.locked_dates`、`Headcount.locked`（整日语义） |

**核心结论**：锁的判定键只有「日期」，没有食堂维度、没有餐次维度；`meal_day_lock` 是写死的整日锁。要按餐锁，必须同时改判定函数、落锁 SQL、4 个接口的响应形状和 3 处前端闸门。

## 4. 推荐方案 A：每食堂 × 每餐

### 4.1 语义

```
lock_deadline(canteen, date, slot) = 上海时间(date, serve_at[canteen][slot]) − lock_lead_minutes[canteen]
locked = now >= lock_deadline
```

- 三餐独立，互不牵连；
- `serve_at` / `lock_lead_minutes` 任一为空则继承全局默认；四个字段**逐字段**回退（允许「开饭时刻自设、提前量跟随全局」）；
- `lead` 允许跨越任意天数（12h、30h 都合法，算术天然支持），因此 UI 只能显示绝对时刻，不能再写「提前一天」。

举例（食堂设 早 07:30 / 中 12:00 / 晚 17:30，提前 12 小时）：

| 餐次 | 开饭 | 锁定时刻 |
| --- | --- | --- |
| 早 | D 07:30 | D−1 19:30 |
| 中 | D 12:00 | D 00:00 |
| 晚 | D 17:30 | D 05:30 |

对比现在的 `D−1 09:00`：三餐都往后挪了，正是用户要的「别那么早锁」。

### 4.2 数据模型

```sql
-- migrations/0007_meal_policy.sql
ALTER TABLE canteen
    ADD COLUMN breakfast_at      TIME,
    ADD COLUMN lunch_at          TIME,
    ADD COLUMN dinner_at         TIME,
    ADD COLUMN lock_lead_minutes INTEGER
        CHECK (lock_lead_minutes IS NULL OR lock_lead_minutes BETWEEN 0 AND 10080);

-- 全局默认（沿用 app_setting + put_setting，见 src/ops/mod.rs:165）
--   serve_breakfast / serve_lunch / serve_dinner  -> "07:30"
--   lock_lead_minutes                             -> 720

DROP TABLE meal_day_lock;   -- 只写不读，无外键、无导出，DROP 安全
```

选择「canteen 加列」而不是「canteen_meal_policy 行表」：餐次固定三个，行表要 3 倍行数、每次查询多一次 join/聚合，收益为零。

**不引入新的落锁表**：`meal_order.locked_at` 已经逐行存在，是「锁定不可逆」的凭据。全局那个 `meal_day_lock` 从来不读，直接删掉。若将来需要「空餐也算锁过」的强保证，再加 `meal_lock_event`（决策点 5）。

### 4.3 判定与落锁

新增 [src/domain.rs](../src/domain.rs)：

```rust
pub struct MealPolicy {
    pub serve: [NaiveTime; 3],     // 早 / 中 / 晚
    pub lead: chrono::Duration,    // 分钟
}

impl MealPolicy {
    pub fn deadline(&self, date: NaiveDate, slot: &str) -> DateTime<Utc> {
        shanghai_at(date, self.serve[idx(slot)]) - self.lead
    }
    pub fn locked(&self, date: NaiveDate, slot: &str, now: DateTime<Utc>) -> bool {
        now >= self.deadline(date, slot)
    }
}
```

`persist_locks(date)` 用一条 SQL 覆盖整日（Postgres 直接算，别在 Rust 里循环 300 人）：

```sql
UPDATE meal_order o
   SET locked_at = $2
 WHERE o.meal_date = $1
   AND o.locked_at IS NULL
   AND $2 >= (
        (o.meal_date + CASE o.slot
              WHEN 'breakfast' THEN COALESCE(c.breakfast_at, d.bf)
              WHEN 'lunch'     THEN COALESCE(c.lunch_at,     d.lu)
              ELSE                  COALESCE(c.dinner_at,    d.di) END)::timestamp
        AT TIME ZONE 'Asia/Shanghai')
        - make_interval(mins => COALESCE(c.lock_lead_minutes, d.lead))
```

（`c` = `canteen` 左连接，`d` = 三个 `app_setting` 默认值；`canteen_id IS NULL` 的行按全局默认判。）

各写入口的规则：

| 入口 | 规则 |
| --- | --- |
| `put_meal` | **双闸**：目标食堂该餐已锁 → 403 `meal_locked`；已有行所属食堂该餐已锁 → 也 403（不许「迁出」）。`ordering=false` 用全局默认判 |
| `admin_put_meal` | 不拦（`meal.admin_override` + 范围），但按该行食堂策略补 `locked_at` |
| `generate_range` / `write_resolved` | 逐行按 DSL 里该 slot 的 `canteen_id` 判 |
| `put_slot` / 模板预览 | 只改 DSL；`locked` 逐 slot 返回 |
| `headcount` / `admin_list_meals` | 返回 `slots_locked: {breakfast,lunch,dinner}`，`locked` 保留 = 三餐全锁（兼容） |
| `home_board` | 每 slot 增 `serve_at`/`lock_deadline`；`days[].locked` 保留 = 全锁 |
| `list_meals` | `items[].locked` 已是逐行；`locked_dates` 保留「三餐全锁的日期」语义（Android `Models.kt:154` 与老前端都不炸，新前端改用逐餐） |
| `maintenance` | `persist_lock_if_needed(date)` → `persist_locks(date)`，仍覆盖 today−1 … today+2 |

### 4.4 配置项

```toml
[schedule]
default_breakfast = "07:30"   # 必填，部署方填写
default_lunch     = "12:00"
default_dinner    = "17:30"
lock_lead_minutes = 720       # 必填
# lock_time 已废弃：保留一版接受但忽略并打 warn，下个版本删除
```

- 首次启动把四个值写进 `app_setting`（与 `email_enabled` / `mean_threshold` 完全同一套模式，见 [src/ops/mod.rs:137-163](../src/ops/mod.rs)），之后**以库值为准**，重启不回退；
- 升级提醒：生产 `config.toml` 是挂载文件，新键缺失会让进程拒绝启动（[src/config.rs:127](../src/config.rs) 的 `req_time` 行为）。发布说明里必须写清「先改配置再拉镜像」。

### 4.5 权限

| 动作 | 权限 | 说明 |
| --- | --- | --- |
| 读某食堂策略 | `menu.read` + 范围，或该食堂成员 | 员工端从 `/api/me/home` 直接拿到，不必单独请求 |
| 改本食堂策略 | `menu.write` + 范围 | `canteen` 角色自带，不新增权限码 |
| 改全局默认 | `system.super` | 与阈值/邮箱同页风格 |

审计：`canteen_meal_policy_update`（含前后值）、`meal_policy_default_update`。先鉴权再查数（[AGENTS.md](../AGENTS.md) 约定）。

### 4.6 接口

新增：

- `GET /api/canteens/:id/meal-policy` → `{breakfast_at, lunch_at, dinner_at, lock_lead_minutes, effective: {...}, inherited: {…}}`
- `PUT /api/canteens/:id/meal-policy`（`menu.write` + 范围）
- `GET|PUT /api/admin/settings/meal-policy`（`system.super`），返回播种值与「有多少食堂在继承」
- `GET /api/canteens` 列表项增加策略摘要（员工端选食堂时能显示「该食堂 12:00 开饭」）

改形状（都**只加字段不删**，一期客户端不坏）：

- `/api/me/home`：`days[].slots[slot].locked` 改为逐 slot 真值；新增 `serve_at`、`lock_deadline`；
- `/api/me/meals`：同上，`locked_dates` 语义收窄为「三餐全锁」；
- `/api/canteens/:id/headcount`、`/api/admin/meals`：`slots_locked` 三键。

### 4.7 前端

1. **员工端**（[EmployeePage.vue](../web/src/pages/EmployeePage.vue)）：`dayLocked(day)`（:532-533，依赖 `lockedDates` :129/:269）→ `slotLocked(day, slot)`；按钮文案「早饭 已锁定」保留，副行加「D−1 19:30 截止」；删掉「次日三餐一起锁定」的提示条（:693）。`locked_dates` 从此只作兼容字段，前端不再消费。
2. **新页「报餐设置」**（横屏，侧栏「食堂运营」组，`menu.write` 可见）：三个开饭时刻 + 一个提前分钟数，每项一个「跟随全局」开关；保存前提示「已过去截止的餐次不会因此重新开放」；`system.super` 在同页顶部多一块「全局默认」。
3. **人数总览**（[OverviewPage.vue:40,59](../web/src/pages/OverviewPage.vue)）：pill 改成列表「早 已锁 / 中 未锁 / 晚 未锁」。
4. **导航**：[App.vue:33,104-108](../web/src/App.vue) 加 `mealPolicy` 分组项。

## 5. 备选方案

| | 方案 B：只做全局 | 方案 C：每食堂但三餐同锁 |
| --- | --- | --- |
| 形态 | 一个全局 `serve_at`+`lead`，所有食堂共用 | 每食堂只设「最早那餐」的开饭时刻，三餐在同一个 deadline 锁 |
| 工作量 | 最小（1 张设置页 + 改 12 处读取） | 中（数据模型同 A，判定键只到 canteen+date） |
| 缺陷 | 食堂无法自治，问题没根治 | 午饭晚饭仍被早饭时刻拖早，等于换汤不换药 |

推荐 A：数据模型与 B/C 的差量很小（4 列 vs 2 列），但语义彻底。

## 6. 迁移与兼容

| 项 | 处理 |
| --- | --- |
| `schedule.lock_time` | 保留解析一版、忽略并 warn；新键必填。部署配置同 PR 更新 |
| `meal_day_lock` | `DROP TABLE`；仓库内确认**无读点**、不在导出清单，但 [tests/phase1_api.rs:300](../tests/phase1_api.rs) 的 `TRUNCATE` 列表含它，迁移同 PR 删掉该行 |
| 历史 `meal_order.locked_at` | 原样保留，升级后不会解锁 |
| 升级当天 | 旧值 09:00 不再生效，新值立即按库值算——升级前先在 `app_setting` 写好默认值（迁移里给一次性 INSERT，值取新 config） |
| 导出 | `canteens.json` 增 4 列（[src/ops/admin.rs:654,704-710](../src/ops/admin.rs)），便于整库搬迁 |
| Android | `Headcount.locked`/`locked_dates` 保持「整天全锁」语义，本期不改客户端 |
| e2e | seed 一个确定的策略（如 早 07:30 / 12h），P0-1 由「周日 09:00 后已锁」改为按策略算的绝对时刻（[e2e/README.md:41-48](../e2e/README.md)） |
| 压测切片 | [e2e/scale/roster.mjs:146](../e2e/scale/roster.mjs) 与 [docs/testing-scale-journey.md:120](testing-scale-journey.md) 的 T0–T5 时刻重算 |

## 7. 影响面清单

**后端（约 8 文件）**：[src/config.rs](../src/config.rs)（新键 + 旧键 warn）、[src/domain.rs](../src/domain.rs)（`MealPolicy`，替换 `lock_deadline`/`meal_is_locked`）、[src/ops/meal.rs](../src/ops/meal.rs)（12 处 + `persist_locks`）、[src/ops/catalog.rs](../src/ops/catalog.rs)（`headcount`、策略加载）、[src/ops/admin.rs](../src/ops/admin.rs)（canteen 增删改、导出、全局默认）、[src/routes.rs](../src/routes.rs)（4 条新路由）、[src/state.rs](../src/state.rs)（可选：策略缓存）、新增 `migrations/0007_meal_policy.sql`。

**前端（6 文件）**：EmployeePage、OverviewPage、新 CanteenPolicyPage、App.vue、api.ts（类型）、session.ts（canteen 摘要）。

**文档（8 处）**：requirements §4.3、design.md §5/§6、AGENTS.md「截止」、01-data-flow.md:123-125,196,218、03-transactions.md:36、02-user-interaction.md:105、dfd-2-meal / tx-2-meal-report / tx-3-lock / ux-7-meal-cell 四张 mermaid、e2e/README.md。

**测试**：[src/domain.rs:720-726](../src/domain.rs) 单测、[tests/phase1_api.rs](../tests/phase1_api.rs) 的配置构造与锁定断言、e2e 三条步骤文件。

## 8. 风险

1. **语义变更期不一致**：老前端 + 新后端会出现「显示未锁、写入 403」。缓解：先发后端（响应只加字段），再发前端。
2. **改设置立即生效**：管理员把提前量从 12h 调到 24h，正在报的餐立刻锁上。缓解：保存接口返回「本次影响 N 个餐次」，前端二次确认 + 审计留痕；已落锁行不回退。
3. **跨日边界**：`lead` 大于开饭时刻会落到前一天甚至前两天。缓解：`deadline` 是纯算术，但 UI 一律显示绝对时刻；单测覆盖 0 / 4h / 12h / 30h / 168h。
4. **`canteen_id IS NULL` 的行**（只写「不报」的历史行）归属不清。缓解：统一按全局默认判，并在文档写死。
5. **迁移窗口**：新配置未就位时进程起不来。缓解：发布说明 + 启动错误信息点名缺哪个键（现有行为已如此）。
6. **并发改设置**：两个管理员同时保存 → 后写覆盖。接受（审计两条），不引入乐观锁。

## 9. 决策点（需要拍板）

| # | 问题 | 推荐 |
| --- | --- | --- |
| 1 | 锁的粒度：按餐各自锁 / 三餐同一时刻锁 | **按餐**（方案 A） |
| 2 | 设置层级：只全局 / 只食堂 / 全局默认+食堂覆盖 | **全局默认 + 食堂覆盖** |
| 3 | 提前量的单位与范围 | **分钟，0–10080**（前端按小时+分钟展示） |
| 4 | 谁能改本食堂时间 | **`menu.write` + 食堂范围**（食堂自己管） |
| 5 | 调参能否让「已过截止但没人触发落锁」的餐重新开放 | **不能**；维护任务每轮落锁，落锁后永不回退。如需「重开」另做一次性超管操作 |
| 6 | 评分窗是否也改成「开饭 + 餐后 N 分钟」 | **本期不动**，保留 `breakfast_after/lunch_after/dinner_after`（语义是「餐后起算」，不是开饭） |
| 7 | `canteen_id` 为空的行用哪套时间 | **全局默认** |
| 8 | 跨食堂「迁出」是否也被旧食堂的锁拦住 | **拦**（双闸） |

## 10. 实施顺序与验收

1. **PR1 地基**：迁移 0007、config 新键 + 播种、`MealPolicy`、单测。验收：`cargo test` 绿；旧行为未变（`lock_time` 仍生效）。
2. **PR2 后端切轨**：12 处调用点 + 4 条新路由 + 审计 + 导出。验收：`tests/phase1_api.rs` 新增「食堂 A 已锁、食堂 B 同餐未锁」用例；`/api/me/home` 逐 slot 正确。
3. **PR3 前端**：员工端按餐闸 + 新设置页 + 文案。验收：真机竖屏/横屏各走一遍；e2e P0-1 改写后通过。
4. **PR4 文档与周边**：文档 8 处、4 张图、e2e 切片、Android 字段确认。验收：`cargo sqlx prepare`、`pnpm lint`、`docs/diagrams` 重新出图。

粗估：PR1+PR2 约 1 天，PR3 约半天，PR4 约半天。总量约 2 天，不含评审。
## 11. 附录：2026-12-01 中午「下一顿」显示 12 月 3 日

### 现象

12 月 1 日中午打开员工端首页，「下一顿已报餐」卡片显示 **12 月 3 日**。

### 卡片是怎么选的

`home_board`（[src/ops/meal.rs:957-1074](../src/ops/meal.rs)）从今天起 14 天逐日逐餐找**第一条 `ordering = true` 的行**，跳过「当前已过该餐餐后时刻」的槽位；前端只渲染这一条（[EmployeePage.vue:581-591](../web/src/pages/EmployeePage.vue)）。所以 12:00 时看到 12/3，等价于：**12/1 午饭、12/1 晚饭、12/2 全天都没有 `ordering = true` 的行**。

### 那两天为什么没有行

`lock_time = 09:00` 的规则下，12/1 的截止是 11/30 09:00、12/2 的截止是 12/1 09:00 —— **12 月 1 日中午，今天和明天都已经锁了**。而生成器是按**整天**判断的：

```rust
// src/ops/meal.rs:662-671
while date <= end {
    if meal_is_locked(date, …) { persist_lock_if_needed(date).await?; }   // 整天跳过
    else { for slot in SLOTS { write_resolved(…).await?; } }
    date += Duration::days(1);
}
```

于是 12/1 09:00 之后发生的任何写入——保存班制（`put_shift`，[src/ops/meal.rs:60](../src/ops/meal.rs)）、保存模板（`put_template`，[:132](../src/ops/meal.rs)）、预览点格子（`put_slot`，[:177](../src/ops/meal.rs)）——都写不进 12/1 与 12/2，**第一个能写的日期就是 12/3**。而上二休四的默认 `SlotFlags` 三餐全开（[src/domain.rs:135-143](../src/domain.rs)），所以一旦保存班制，能生成的日期就直接从 12/3 开始。

触发条件（满足其一即可复现）：

1. 12/1 09:00 之后才第一次设班制 / 模板；
2. 09:00 之后改过班制或模板（`put_shift` 会整份替换 DSL）；
3. 新注册账号首次设置（注册 → 绑食堂 → 中午设班制）。

### 顺带暴露的三个真问题

| # | 问题 | 位置 |
| --- | --- | --- |
| 1 | 保存班制/模板后**静默跳过**已锁日期：接口只回 `generated` 条数，前端却提示「已设为上二休四」，用户以为报上了 | [meal.rs:60-75](../src/ops/meal.rs)、[EmployeePage.vue:346-355](../web/src/pages/EmployeePage.vue) |
| 2 | 「下一顿」用评分窗起点（`breakfast_after = 09:30` 等）判断「这餐还没到」，与开饭时刻、截止时刻都无关：12:00 仍会把「今天午饭」当下一顿，19:30 前也一直认为晚饭没开始 | [meal.rs:979](../src/ops/meal.rs) |
| 3 | 卡片只认「已报餐」，未定与已锁都不提示，用户只能看到日期莫名跳了两天 | [EmployeePage.vue:592-596](../web/src/pages/EmployeePage.vue) |

### 与本次改造的关系

新口径下同一时刻（12/1 12:00，按早 07:30 / 中 12:00 / 晚 17:30、提前 12 小时）：12/1 晚饭的截止是 12/1 05:30，仍已锁；但 **12/2 全天是开的**，生成器会写 12/2，卡片就不会跳到 12/3。

对应的验收标准：[specs/meal-policy/requirements.md](../specs/meal-policy/requirements.md) 的需求 3.7（三餐独立判定）与需求 5.3/5.4（不得静默跳过、要告诉员工哪些天已截止）。
