<script setup lang="ts">
// 报餐截止：每个食堂按自己的开饭时刻提前 N 分钟锁。留在「跟随全局」就吃 config 的默认值。
import { computed, onMounted, ref, watch } from "vue";
import { ElMessage } from "element-plus";
import { api, SLOT_NAME, type Slot } from "../api";
import { auth, managedCanteens } from "../session";

interface Own {
  breakfast_at: string | null;
  lunch_at: string | null;
  dinner_at: string | null;
  lock_lead_minutes: number | null;
}

interface Effective {
  breakfast_at: string;
  lunch_at: string;
  dinner_at: string;
  lock_lead_minutes: number;
}

interface Deadline {
  serve_at: string;
  lock_deadline: string;
  locked: boolean;
}

interface PolicyBody {
  canteen_id: string;
  name: string;
  own: Own;
  effective: Effective;
  inherited: Record<string, boolean>;
  defaults: Effective;
  deadlines: Record<string, Record<Slot, Deadline>>;
}

type TimeKey = "breakfast_at" | "lunch_at" | "dinner_at";

const SLOTS: Slot[] = ["breakfast", "lunch", "dinner"];
const timeKey = (slot: Slot) => `${slot}_at` as TimeKey;

const canteens = computed(() => managedCanteens());
const canteenId = ref("");
const loading = ref(true);
const saving = ref(false);
const body = ref<PolicyBody | null>(null);

const follow = ref<Record<string, boolean>>({
  breakfast_at: true,
  lunch_at: true,
  dinner_at: true,
  lock_lead_minutes: true,
});
const times = ref<Record<TimeKey, string>>({
  breakfast_at: "07:30",
  lunch_at: "12:00",
  dinner_at: "17:30",
});
const leadHours = ref(12);

function apply(next: PolicyBody) {
  body.value = next;
  follow.value = { ...next.inherited };
  times.value = {
    breakfast_at: next.effective.breakfast_at,
    lunch_at: next.effective.lunch_at,
    dinner_at: next.effective.dinner_at,
  };
  leadHours.value = next.effective.lock_lead_minutes / 60;
}

async function load() {
  if (!canteenId.value) {
    loading.value = false;
    return;
  }
  loading.value = true;
  try {
    apply(await api<PolicyBody>(`/api/canteens/${canteenId.value}/meal-policy`));
  } catch (error) {
    ElMessage.error(String(error));
  } finally {
    loading.value = false;
  }
}

function save() {
  if (!canteenId.value || saving.value) return;
  saving.value = true;
  const payload = {
    breakfast_at: follow.value.breakfast_at ? null : times.value.breakfast_at,
    lunch_at: follow.value.lunch_at ? null : times.value.lunch_at,
    dinner_at: follow.value.dinner_at ? null : times.value.dinner_at,
    lock_lead_minutes: follow.value.lock_lead_minutes ? null : Math.round(leadHours.value * 60),
  };
  api<PolicyBody>(`/api/canteens/${canteenId.value}/meal-policy`, {
    method: "PUT",
    body: JSON.stringify(payload),
  })
    .then((next) => {
      apply(next);
      ElMessage.success("已保存。改完立即生效，已经锁定的餐不会因此解锁。");
    })
    .catch((error) => ElMessage.error(String(error)))
    .finally(() => {
      saving.value = false;
    });
}

function clock(iso: string) {
  const at = new Date(iso);
  return `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`;
}

function deadlineText(date: string, slot: Slot) {
  const row = body.value?.deadlines?.[date]?.[slot];
  if (!row) return "";
  return row.locked ? `${clock(row.lock_deadline)} 已锁` : clock(row.lock_deadline);
}

const previewDays = computed(() =>
  Object.keys(body.value?.deadlines ?? {}).map((date) => ({ date })).slice(0, 3),
);

watch(canteenId, load);
onMounted(() => {
  canteenId.value = canteens.value[0]?.id ?? auth.canteenId;
  void load();
});
</script>

<template>
  <div>
    <h1 class="page-title">报餐截止</h1>
    <div class="card box">
      <el-alert
        type="warning"
        show-icon
        :closable="false"
        title="每餐的开饭时刻往前推 N 分钟就是这一餐的报餐截止。改完立即生效；已经锁定的餐不会因此重新开放。"
      />
      <div class="row">
        <span class="label">食堂</span>
        <el-select v-model="canteenId" placeholder="选择食堂" style="width: 220px">
          <el-option v-for="item in canteens" :key="item.id" :label="item.name" :value="item.id" />
        </el-select>
      </div>

      <template v-if="body && !loading">
        <div v-for="slot in SLOTS" :key="slot" class="row">
          <span class="label">{{ SLOT_NAME[slot] }}开饭</span>
          <el-time-picker
            v-model="times[timeKey(slot)]"
            format="HH:mm"
            value-format="HH:mm"
            :disabled="follow[timeKey(slot)]"
            placeholder="HH:mm"
            style="width: 140px"
          />
          <el-switch v-model="follow[timeKey(slot)]" active-text="跟随全局" />
          <span class="muted">全局 {{ body.defaults[timeKey(slot)] }}</span>
        </div>

        <div class="row">
          <span class="label">提前锁定</span>
          <el-input-number v-model="leadHours" :min="0" :max="168" :step="0.5" :precision="1" :disabled="follow.lock_lead_minutes" />
          <span class="muted">小时</span>
          <el-switch v-model="follow.lock_lead_minutes" active-text="跟随全局" />
          <span class="muted">全局 {{ (body.defaults.lock_lead_minutes / 60).toFixed(1) }} 小时</span>
        </div>

        <div class="row">
          <span class="label" />
          <el-button type="primary" :loading="saving" @click="save">保存</el-button>
        </div>

        <el-table :data="previewDays" size="small" class="preview">
          <el-table-column prop="date" label="日期" width="140" />
          <el-table-column v-for="slot in SLOTS" :key="slot" :label="`${SLOT_NAME[slot]}截止`">
            <template #default="{ row }">{{ deadlineText(row.date, slot) }}</template>
          </el-table-column>
        </el-table>
        <p class="muted">按当前生效值算的未来三天；「已锁」表示此刻已过截止。</p>
      </template>
      <el-empty v-else-if="loading" description="加载中" />
      <el-empty v-else description="没有可管理的食堂" />
    </div>
  </div>
</template>

<style scoped>
.box { padding: 18px; display: flex; flex-direction: column; gap: 14px; }
.row { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
.label { width: 96px; color: #4b5563; }
.muted { color: #6b7280; font-size: 13px; }
.preview { max-width: 720px; }
</style>
