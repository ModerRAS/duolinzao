//! 报餐锁定与开饭时刻：全局默认来自 config，每个食堂可以在库里逐项覆盖。
//!
//! 锁定时刻 = 该餐开饭时刻 − 提前分钟数，按 (食堂, 日期, 餐次) 各自判定。
//! 行上没有食堂（历史「不报」行）时按全局默认判。

use std::collections::HashMap;

use chrono::{DateTime, Duration, NaiveTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::audit_user;
use crate::domain::{shanghai_date, MealPolicy, SLOTS};
use crate::error::AppError;
use crate::extract::CurrentUser;
use crate::rbac::{authorize, authorize_any, Perm};
use crate::state::AppState;

/// 一次请求内用到的全部食堂策略。食堂上限 10 个，一次全量读回比按食堂逐个查更省事。
#[derive(Debug, Clone)]
pub struct PolicySet {
    defaults: MealPolicy,
    by_canteen: HashMap<Uuid, MealPolicy>,
}

impl PolicySet {
    pub fn defaults(&self) -> MealPolicy {
        self.defaults
    }

    /// 行上没有食堂（历史「不报」行）时按全局默认判。
    pub fn for_canteen(&self, canteen_id: Option<Uuid>) -> MealPolicy {
        canteen_id
            .and_then(|id| self.by_canteen.get(&id).copied())
            .unwrap_or(self.defaults)
    }
}

pub fn default_policy(state: &AppState) -> MealPolicy {
    MealPolicy {
        breakfast: state.config.breakfast_after,
        lunch: state.config.lunch_after,
        dinner: state.config.dinner_after,
        lock_lead_minutes: state.config.lock_lead_minutes,
    }
}

pub async fn load(state: &AppState) -> Result<PolicySet, AppError> {
    let defaults = default_policy(state);
    let rows =
        sqlx::query("SELECT id, breakfast_at, lunch_at, dinner_at, lock_lead_minutes FROM canteen")
            .fetch_all(&state.pool)
            .await?;
    let mut by_canteen = HashMap::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.get("id");
        let policy = MealPolicy {
            breakfast: row
                .get::<Option<NaiveTime>, _>("breakfast_at")
                .unwrap_or(defaults.breakfast),
            lunch: row
                .get::<Option<NaiveTime>, _>("lunch_at")
                .unwrap_or(defaults.lunch),
            dinner: row
                .get::<Option<NaiveTime>, _>("dinner_at")
                .unwrap_or(defaults.dinner),
            lock_lead_minutes: row
                .get::<Option<i32>, _>("lock_lead_minutes")
                .map(i64::from)
                .unwrap_or(defaults.lock_lead_minutes),
        };
        by_canteen.insert(id, policy);
    }
    Ok(PolicySet {
        defaults,
        by_canteen,
    })
}

/// 食堂自己的覆盖值；NULL 表示跟随全局默认。
#[derive(Debug, Clone, Copy, Default)]
pub struct OwnPolicy {
    pub breakfast: Option<NaiveTime>,
    pub lunch: Option<NaiveTime>,
    pub dinner: Option<NaiveTime>,
    pub lock_lead_minutes: Option<i64>,
}

pub fn fmt_time(value: NaiveTime) -> String {
    value.format("%H:%M").to_string()
}

fn parse_time(value: &str, field: &str) -> Result<NaiveTime, AppError> {
    NaiveTime::parse_from_str(value, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(value, "%H:%M:%S"))
        .map_err(|_| {
            AppError::bad(
                "meal_policy_time_invalid",
                format!("{field} 需要 HH:MM 形式的时间"),
            )
        })
}

fn parse_lead(value: &Value) -> Result<Option<i64>, AppError> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => {
            let minutes = number
                .as_i64()
                .ok_or_else(|| AppError::bad("meal_policy_lead_invalid", "提前量需要整数分钟"))?;
            if !(0..=10080).contains(&minutes) {
                return Err(AppError::bad(
                    "meal_policy_lead_invalid",
                    "提前量要在 0 到 10080 分钟之间",
                ));
            }
            Ok(Some(minutes))
        }
        _ => Err(AppError::bad(
            "meal_policy_lead_invalid",
            "提前量需要整数分钟",
        )),
    }
}

fn parse_optional_time(
    body: &Map<String, Value>,
    field: &str,
) -> Result<Option<NaiveTime>, AppError> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => parse_time(text.trim(), field).map(Some),
        Some(_) => Err(AppError::bad(
            "meal_policy_time_invalid",
            format!("{field} 需要 HH:MM 形式的时间"),
        )),
    }
}

fn load_own(row: &sqlx::postgres::PgRow) -> OwnPolicy {
    OwnPolicy {
        breakfast: row.get::<Option<NaiveTime>, _>("breakfast_at"),
        lunch: row.get::<Option<NaiveTime>, _>("lunch_at"),
        dinner: row.get::<Option<NaiveTime>, _>("dinner_at"),
        lock_lead_minutes: row
            .get::<Option<i32>, _>("lock_lead_minutes")
            .map(i64::from),
    }
}

fn own_json(own: OwnPolicy) -> Value {
    json!({
        "breakfast_at": own.breakfast.map(fmt_time),
        "lunch_at": own.lunch.map(fmt_time),
        "dinner_at": own.dinner.map(fmt_time),
        "lock_lead_minutes": own.lock_lead_minutes,
    })
}

fn effective_json(policy: MealPolicy) -> Value {
    json!({
        "breakfast_at": fmt_time(policy.breakfast),
        "lunch_at": fmt_time(policy.lunch),
        "dinner_at": fmt_time(policy.dinner),
        "lock_lead_minutes": policy.lock_lead_minutes,
    })
}

fn resolved_policy(defaults: MealPolicy, own: OwnPolicy) -> MealPolicy {
    MealPolicy {
        breakfast: own.breakfast.unwrap_or(defaults.breakfast),
        lunch: own.lunch.unwrap_or(defaults.lunch),
        dinner: own.dinner.unwrap_or(defaults.dinner),
        lock_lead_minutes: own.lock_lead_minutes.unwrap_or(defaults.lock_lead_minutes),
    }
}

fn deadlines_json(policy: MealPolicy, days: i64, now: DateTime<Utc>) -> Value {
    let today = shanghai_date(now);
    let mut out = Map::new();
    for offset in 0..days {
        let date = today + Duration::days(offset);
        let mut slots = Map::new();
        for slot in SLOTS {
            slots.insert(
                (*slot).to_string(),
                json!({
                    "serve_at": fmt_time(policy.serve_at(slot)),
                    "lock_deadline": policy.lock_deadline(date, slot),
                    "locked": policy.is_locked(date, slot, now),
                }),
            );
        }
        out.insert(date.to_string(), Value::Object(slots));
    }
    Value::Object(out)
}

/// 列表里给前端看的策略摘要：生效值 + 哪几项在继承全局。
pub fn policy_view(row: &sqlx::postgres::PgRow, defaults: MealPolicy) -> Value {
    let own = load_own(row);
    let policy = resolved_policy(defaults, own);
    json!({
        "breakfast_at": fmt_time(policy.breakfast),
        "lunch_at": fmt_time(policy.lunch),
        "dinner_at": fmt_time(policy.dinner),
        "lock_lead_minutes": policy.lock_lead_minutes,
        "inherited": {
            "breakfast_at": own.breakfast.is_none(),
            "lunch_at": own.lunch.is_none(),
            "dinner_at": own.dinner.is_none(),
            "lock_lead_minutes": own.lock_lead_minutes.is_none(),
        },
    })
}

async fn canteen_row(state: &AppState, canteen_id: Uuid) -> Result<(String, OwnPolicy), AppError> {
    let row = sqlx::query(
        "SELECT name, breakfast_at, lunch_at, dinner_at, lock_lead_minutes FROM canteen WHERE id = $1",
    )
    .bind(canteen_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::bad("canteen_not_found", "食堂不存在"))?;
    Ok((row.get::<String, _>("name"), load_own(&row)))
}

pub async fn get_canteen_policy(
    state: &AppState,
    user: &CurrentUser,
    canteen_id: Uuid,
) -> Result<Value, AppError> {
    let _ = authorize_any(
        &user.assignments,
        &[Perm::MenuRead, Perm::OptimizerRead, Perm::MealAdminOverride],
        Some(canteen_id),
    )?;
    let defaults = default_policy(state);
    let (name, own) = canteen_row(state, canteen_id).await?;
    let policy = resolved_policy(defaults, own);
    Ok(json!({
        "canteen_id": canteen_id,
        "name": name,
        "own": own_json(own),
        "effective": effective_json(policy),
        "inherited": {
            "breakfast_at": own.breakfast.is_none(),
            "lunch_at": own.lunch.is_none(),
            "dinner_at": own.dinner.is_none(),
            "lock_lead_minutes": own.lock_lead_minutes.is_none(),
        },
        "defaults": effective_json(defaults),
        "deadlines": deadlines_json(policy, 14, state.clock.now()),
    }))
}

pub async fn put_canteen_policy(
    state: &AppState,
    user: &CurrentUser,
    canteen_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, AppError> {
    let hit = authorize(&user.assignments, Perm::MenuWrite, Some(canteen_id))?;
    let breakfast = parse_optional_time(body, "breakfast_at")?;
    let lunch = parse_optional_time(body, "lunch_at")?;
    let dinner = parse_optional_time(body, "dinner_at")?;
    let lock_lead_minutes = match body.get("lock_lead_minutes") {
        Some(value) => parse_lead(value)?,
        None => None,
    };
    let (name, before) = canteen_row(state, canteen_id).await?;
    let defaults = default_policy(state);
    sqlx::query(
        r#"
        UPDATE canteen
        SET breakfast_at = $2,
            lunch_at = $3,
            dinner_at = $4,
            lock_lead_minutes = $5
        WHERE id = $1
        "#,
    )
    .bind(canteen_id)
    .bind(breakfast)
    .bind(lunch)
    .bind(dinner)
    .bind(lock_lead_minutes.map(|value| value as i32))
    .execute(&state.pool)
    .await?;
    let after = OwnPolicy {
        breakfast,
        lunch,
        dinner,
        lock_lead_minutes,
    };
    let policy = resolved_policy(defaults, after);
    audit_user(
        state,
        user,
        &hit,
        "canteen_meal_policy_update",
        Some("canteen"),
        Some(canteen_id.to_string()),
        json!({"before": own_json(before), "after": own_json(after)}),
    )
    .await?;
    Ok(json!({
        "canteen_id": canteen_id,
        "name": name,
        "own": own_json(after),
        "effective": effective_json(policy),
        "inherited": {
            "breakfast_at": after.breakfast.is_none(),
            "lunch_at": after.lunch.is_none(),
            "dinner_at": after.dinner.is_none(),
            "lock_lead_minutes": after.lock_lead_minutes.is_none(),
        },
        "defaults": effective_json(defaults),
        "deadlines": deadlines_json(policy, 14, state.clock.now()),
    }))
}
