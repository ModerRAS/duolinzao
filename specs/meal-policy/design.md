> **实现状态（2026-12-01）**：已实现并合入 `feat/meal-policy`。落地时对早期草案做了三处简化，以代码为准：
>
> 1. 全局默认留在 `config.toml`（`breakfast_after / lunch_after / dinner_after` 即开饭时刻，新增 `lock_lead_minutes`），**不再存 `app_setting`、不加总管「全局默认」页**；食堂覆盖写在 `canteen` 表的四列上，NULL 即跟随全局。总管理要改默认就改配置文件重发。
> 2. 不再新增落锁表：`meal_day_lock` 直接 DROP，不可逆凭据就是已有的 `meal_order.locked_at`；落锁由 `persist_locks(date)` 两条 SQL 按行判。
> 3. 评分窗与供应冻结**跟着开饭时刻走**（同一字段），所以没有「评分窗保持不动」这一说——开饭时刻本来就是它们的起算点。
>
> 权限：食堂用 `menu.write` + 食堂范围改本食堂，`GET` 允许 `menu.read / optimizer.read / meal.admin_override`。接口 `GET|PUT /api/canteens/:id/meal-policy`。前端新增横屏「报餐截止」页。

# 技术方案

## 架构

```mermaid
flowchart LR
  subgraph 配置
    CFG["config.toml<br/>default_breakfast/lunch/dinner<br/>lock_lead_minutes"] --> SEED["首次启动播种"]
    SEED --> SET[("app_setting<br/>serve_* / lock_lead_minutes")]
    SET --> DEF["全局默认策略"]
    CAN["canteen<br/>breakfast_at/lunch_at/dinner_at<br/>lock_lead_minutes"] --> RES["策略解析 COALESCE(逐字段)"]
    DEF --> RES
  end
  RES --> DOM["domain::MealPolicy<br/>deadline / is_locked"]
  DOM --> MEAL["ops/meal.rs<br/>12 处判定点"]
  DOM --> CAT["ops/catalog.rs<br/>headcount"]
  MEAL --> LOCK[("meal_order.locked_at<br/>（唯一的落锁凭据）")]
```

策略解析一次请求做一次：读 `app_setting` 四个键 + 本次涉及的食堂行，逐字段 `COALESCE` 成 `MealPolicy`。食堂数 ≤10，不做缓存；真要缓存也必须带失效，先不引入。

## 数据

```sql
-- migrations/0007_meal_policy.sql
ALTER TABLE canteen
    ADD COLUMN breakfast_at      TIME,
    ADD COLUMN lunch_at          TIME,
    ADD COLUMN dinner_at         TIME,
    ADD COLUMN lock_lead_minutes INTEGER
        CHECK (lock_lead_minutes IS NULL OR lock_lead_minutes BETWEEN 0 AND 10080);

-- 只写不读的整日锁表：仓库内唯一引用是 src/ops/meal.rs 的 INSERT
DROP TABLE IF EXISTS meal_day_lock;
```

全局默认放在 `app_setting`（与 `mean_threshold` / `min_samples` 同表同存取方式）：键为 `serve_breakfast`、`serve_lunch`、`serve_dinner`（值 `"07:30"` 这样的字符串）与 `lock_lead_minutes`（整数）。播种在 `session::bootstrap` 之后、首次请求之前，用 `INSERT … ON CONFLICT (key) DO NOTHING`。

**为什么不建新表**：餐次固定三个，行表要多 3 倍行数与 join；**为什么不保留 `meal_day_lock`**：它从来不读、不在导出清单里，「已锁不可逆」由逐行的 `meal_order.locked_at` 保证。

## 判定

```rust
// src/domain.rs：替换 lock_deadline / meal_is_locked
pub struct MealTimes {
    pub breakfast: chrono::NaiveTime,
    pub lunch: chrono::NaiveTime,
    pub dinner: chrono::NaiveTime,
}

#[derive(Clone, Copy)]
pub struct MealPolicy {
    pub times: MealTimes,
    pub lead_minutes: i64,
}

impl MealPolicy {
    pub fn serve_at(&self, slot: &str) -> chrono::NaiveTime { … }

    pub fn deadline(&self, date: NaiveDate, slot: &str) -> DateTime<Utc> {
        shanghai_at(date, self.serve_at(slot)) - Duration::minutes(self.lead_minutes)
    }

    pub fn is_locked(&self, date: NaiveDate, slot: &str, now: DateTime<Utc>) -> bool {
        now >= self.deadline(date, slot)
    }
}
```

策略解析（新文件 `src/ops/policy.rs`）：

```rust
pub struct PolicySet {
    pub default: MealPolicy,
    by_canteen: HashMap<Uuid, MealPolicy>,
}

impl PolicySet {
    /// 没有任何食堂（ordering=false 的行、未绑定的行）用 default
    pub fn for_canteen(&self, id: Option<Uuid>) -> MealPolicy
}

pub async fn load(state: &AppState, canteen_ids: &[Uuid]) -> Result<PolicySet, AppError>;
pub async fn load_all(state: &AppState) -> Result<PolicySet, AppError>;   // 维护任务用
```

批量落锁一条 SQL 完成（Postgres 负责时区换算，Rust 侧不循环 300 人）：

```sql
UPDATE meal_order o
   SET locked_at = $2
  FROM canteen c
 WHERE o.meal_date = $1
   AND o.locked_at IS NULL
   AND o.canteen_id = c.id
   AND $2 >= (((o.meal_date + CASE o.slot
                    WHEN 'breakfast' THEN COALESCE(c.breakfast_at, $3::time)
                    WHEN 'lunch'     THEN COALESCE(c.lunch_at,     $4::time)
                    ELSE                  COALESCE(c.dinner_at,    $5::time) END)::timestamp)
              AT TIME ZONE 'Asia/Shanghai')
              - make_interval(mins => COALESCE(c.lock_lead_minutes, $6::int));

-- 第二条：o.canteen_id IS NULL 的行直接用 $3/$4/$5/$6 判定
```

`select_at` 语义：`meal_order.locked_at` 一旦非空，任何写路径都不再覆盖（`upsert_order` 的 `WHERE locked_at IS NULL` 已保证），因此调参只能影响尚未落锁的行。

## 接口

| 方法 | 路径 | 权限 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/canteens/:id/meal-policy` | `menu.read` / `menu.write` / `optimizer.read` / `meal.admin_override` 任一 + 范围 | 本食堂自身值与生效值 |
| PUT | `/api/canteens/:id/meal-policy` | `menu.write` + 范围 | 支持 `?dry_run=1` |
| GET | `/api/admin/settings/meal-policy` | `system.super` | 全局默认 + 继承该默认的食堂数 |
| PUT | `/api/admin/settings/meal-policy` | `system.super` | 四项必须齐全 |
| GET | `/api/me/meal-policy?start=&end=` | `meal.self_read` | 本人已绑定食堂在区间内的逐餐可报状态 |

`GET /api/canteens/:id/meal-policy` 响应：

```json
{
  "canteen_id": "…",
  "name": "一食堂",
  "own": { "breakfast_at": "07:30", "lunch_at": null, "dinner_at": null, "lock_lead_minutes": null },
  "effective": { "breakfast_at": "07:30", "lunch_at": "12:00", "dinner_at": "17:30", "lock_lead_minutes": 720 },
  "inherited": { "breakfast_at": false, "lunch_at": true, "dinner_at": true, "lock_lead_minutes": true },
  "defaults": { "breakfast_at": "07:30", "lunch_at": "12:00", "dinner_at": "17:30", "lock_lead_minutes": 720 },
  "next_lock": { "date": "2026-12-02", "slot": "breakfast", "at": "2026-12-01T11:30:00Z" }
}
```

`PUT` 请求体四键均可为 `null`（表示改回继承）。`dry_run=1` 时返回：

```json
{ "would_lock": [{ "date": "2026-12-02", "slot": "lunch", "at": "2026-12-01T16:00:00Z" }], "would_lock_count": 1 }
```

`GET /api/me/meal-policy` 响应（前端据此判断「还没报餐的格子能不能点」）：

```json
{
  "now": "2026-12-01T04:00:00Z",
  "canteens": [{
    "canteen_id": "…", "name": "一食堂",
    "serve_at": { "breakfast": "07:30", "lunch": "12:00", "dinner": "17:30" },
    "lock_lead_minutes": 720,
    "days": {
      "2026-12-02": {
        "breakfast": { "locked": false, "deadline": "2026-12-01T11:30:00Z" },
        "lunch": { "locked": false, "deadline": "2026-12-01T16:00:00Z" },
        "dinner": { "locked": false, "deadline": "2026-12-01T21:30:00Z" }
      }
    }
  }]
}
```

区间上限 31 天，超限返回 400 `range_invalid`。

既有接口只加字段：`/api/me/home` 与 `/api/me/meals` 的每条餐次增 `serve_at`、`lock_deadline`（食堂已知时）；`/api/canteens/:id/headcount`、`/api/admin/meals` 增 `slots_locked: {breakfast,lunch,dinner}`；`locked` 与 `locked_dates` 保留原「整天全锁」语义。

## 调用点

| 文件:行 | 现在 | 改成 |
| --- | --- | --- |
| `ops/meal.rs:174` put_slot | 整日判 | 按该 slot 的食堂策略 |
| `ops/meal.rs:238` put_meal | 整日判 | 双闸：旧行食堂 + 目标食堂 |
| `ops/meal.rs:314` list_meals | 逐日 locked_dates | 保留「三餐全锁」口径，逐行仍按各自食堂 |
| `ops/meal.rs:334` list_meals | 行级 | 用行自己的食堂策略 + `locked_at` |
| `ops/meal.rs:384,409` admin_put_meal | 整日判 | 不拦，但按行食堂补 `locked_at` |
| `ops/meal.rs:463` admin_list_meals | 单布尔 | `slots_locked` |
| `ops/meal.rs:605` generate_template | preview 传 lock_time | preview 传 `&PolicySet` |
| `ops/meal.rs:663` generate_range | 整天跳过 | 逐 slot 判（关键：不再整天丢） |
| `ops/meal.rs:685` write_resolved | 整日判 | 按 resolved.canteen_id |
| `ops/meal.rs:782-803` persist_lock_if_needed | 整日全表 UPDATE | `persist_locks(date)` 两条 SQL（见上） |
| `ops/meal.rs:930` preview | 整日 | 逐 slot |
| `ops/meal.rs:1046` home_board | 整日 | 逐 slot |
| `ops/catalog.rs:781` headcount | 整日 | `slots_locked` |

## 前端

1. 新页 `MealPolicyPage.vue`（横屏，「食堂运营 → 报餐设置」）：食堂选择、三餐时刻、提前分钟数，每项一个「跟随全局」开关；保存前用 `dry_run` 预检并二次确认；`system.super` 额外看到全局默认块。
2. `EmployeePage.vue`：`dayLocked(day)`（:532-533，依赖 `lockedDates` :129/:269）换成 `slotLocked(day, slot)`；没报餐的格子查 `/api/me/meal-policy` 的结果；按钮副行显示「12:00 开饭 · 今日 00:00 截止」；删掉 :693 的整日锁文案；保存班制/模板后按响应提示被跳过的日期。
3. `OverviewPage.vue`：:40 与 :59 改成按餐展示。
4. `App.vue`：新增 `mealPolicy` 页与导航项（`menu.write` 可见）。

## 边界

- `lead=0`：开饭即锁。
- `lead` 大过开饭时刻：截止落在前一天甚至前两天，界面一律显示绝对时刻。
- 上海时区无夏令时，`shanghai_at` 的 `single()` 安全。
- `canteen_id IS NULL` 的行：全局默认。
- 员工跨食堂迁出：旧食堂已锁即拒绝，避免绕过。
- 生成任务：`generate_range` 逐 slot 判，不再整天丢；被跳过的日期要回给调用方。

## 迁移与回滚

- `schedule.lock_time` 保留一版：能解析、忽略、启动打 `warn`；下一版删除。新键缺失按现有规则拒绝启动。
- 发布顺序：迁移 → 后端（只加字段）→ 前端。回滚只需回镜像，`canteen` 新列与 `meal_day_lock` 的删除不可回滚，故迁移前先备份。
- 导出 `canteens.json` 增四列，便于整库搬迁。

## 测试

- `domain`：`lead` 取 0 / 240 / 720 / 1800 / 10080，跨日与跨两天；三餐独立。
- API：同一天同一餐，A 食堂已锁、B 食堂未锁；迁出/迁入双闸；`dry_run` 命中数；全局默认继承；空值回落。
- 生成：已锁食堂的日期不再整天丢，只跳过已锁的 slot。
- e2e：`scripts/e2e.sh` 播种一套确定策略，取消对 09:00 的依赖。
