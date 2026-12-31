<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import {
  Activity, AlertTriangle, ArrowLeft, Check, ChevronRight, FileCode, FileText, FolderOpen,
  History, Inbox, LayoutGrid, Play, Plus, RefreshCw, RotateCcw, Search, ShieldCheck,
  SlidersHorizontal, Sparkles, Trash2, X,
} from 'lucide-vue-next'
import {
  canAnalyzeStatus, EVENT_LABELS, FILTER_OPTIONS, filterIssues,
  statusTone, type ContextView, type IssueEvent, type PatchCheck,
  type Snapshot, type StatusFilter, type Workspace,
} from './issues'
import { computeDiff, diffStats } from './diff'
import { ActionLatch, OwnedResourceLoader } from './async'

const data = ref<Snapshot>()
const selected = ref<number>()
const workspace = computed(() => data.value?.workspaces.find(w => w.id === selected.value))
const issueId = ref<number>()
const issue = computed(() => workspace.value?.issues.find(i => i.id === issueId.value))
const page = ref<'list' | 'history' | 'manage'>('list')
const query = ref('')
const statusFilter = ref<StatusFilter>('pending')
const visible = computed(() => filterIssues(workspace.value?.issues ?? [], query.value, statusFilter.value))
const counts = computed(() => new Map(data.value?.workspaces.map(w => [w.id, filterIssues(w.issues).length])))

// 非响应式同步门闩：模板上的 busyKey 只用于展示忙碌态，准入门闩完全由 ActionLatch 同步裁决。
const mutationLatch = new ActionLatch()
const busyKey = ref('')
const error = ref('')
const notice = ref('')

const contextPreview = ref<ContextView | null>(null)
const contextError = ref('')
const contextLoading = ref(false)
const events = ref<IssueEvent[]>([])
const patchCheck = ref<PatchCheck | null>(null)

const contextLoader = new OwnedResourceLoader<ContextView>()
const eventsLoader = new OwnedResourceLoader<IssueEvent[]>()
const patchLoader = new OwnedResourceLoader<PatchCheck>()

const reviewOpen = ref(false)
const undoConfirmOpen = ref(false)

const reviewDiff = computed(() => {
  const p = issue.value?.patch
  return p ? computeDiff(p.oldText, p.newText) : []
})
const reviewStats = computed(() => diffStats(reviewDiff.value))

const analysisStale = computed(() => {
  const i = issue.value
  const c = contextPreview.value
  if (!i || !c || !i.analysis || !i.contextHash) return false
  if (['applied', 'verifying', 'resolved'].includes(i.status)) return false
  return i.contextHash !== c.contextHash
})

const search = ref<HTMLInputElement>()
const dialog = ref<HTMLDialogElement>()
const mode = ref<'create' | 'settings' | 'delete'>('create')
const titles = { create: '新建工作区', settings: '全局设置', delete: '删除工作区' }
const target = ref<Workspace>()
const blankWorkspace = () => ({ name: '', dir: '', logPath: '' })
const draft = ref(blankWorkspace())
const prefs = ref({ gateway: '', model: '', apiKey: '', clearKey: false })
const dateFormat = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'short', timeStyle: 'medium', hour12: false })
const date = (seconds: number) => dateFormat.format(seconds * 1000)
const initials = (name: string) => Array.from(name).slice(0, 2).join('').toUpperCase()

function selectWorkspace(id?: number) {
  selected.value = id
  page.value = 'list'
  issueId.value = undefined
  statusFilter.value = 'pending'
  query.value = ''
  notice.value = ''
}

function openIssue(id: number) {
  error.value = ''
  notice.value = ''
  issueId.value = id
}

function closeIssue() {
  issueId.value = undefined
}

function loadDetailResources(id: number) {
  contextLoading.value = true
  contextLoader.load(id, i => invoke<ContextView>('issue_context', { id: i }), (val, err) => {
    contextLoading.value = false
    contextPreview.value = val
    contextError.value = err || ''
  })
  eventsLoader.load(id, i => invoke<IssueEvent[]>('issue_events', { id: i }), val => {
    if (val) events.value = val
  })
  patchLoader.load(id, i => invoke<PatchCheck>('check_patch', { id: i }), val => {
    patchCheck.value = val
  })
}

function refreshCurrentDetail() {
  const id = issueId.value
  if (id !== undefined) loadDetailResources(id)
}

async function refreshSnapshot() {
  const fresh = await invoke<Snapshot>('snapshot')
  data.value = fresh
  if (selected.value !== undefined && !fresh.workspaces.some(w => w.id === selected.value)) {
    selectWorkspace(fresh.workspaces[0]?.id)
  } else if (selected.value === undefined && fresh.workspaces.length && page.value !== 'manage') {
    selected.value = fresh.workspaces[0].id
  }
  if (issueId.value !== undefined && workspace.value && !workspace.value.issues.some(i => i.id === issueId.value)) {
    issueId.value = undefined
  }
}

/**
 * 所有写操作统一经由 ActionLatch 同步门闩进入：重叠点击/双击在门闩层直接返回 false，不调用 invoke。
 * 操作失败后同样刷新快照与当前详情事件，让后端落库的冲突/失败审计立即可见。
 */
async function runMutation(
  key: string,
  command: string,
  args?: Record<string, unknown>,
  options?: { keepDialog?: boolean; closeReview?: boolean },
): Promise<boolean> {
  const ok = await mutationLatch.tryRun(key, async () => {
    busyKey.value = key
    error.value = ''
    notice.value = ''
    try {
      const result = await invoke<unknown>(command, args)
      if (!options?.keepDialog) dialog.value?.close()
      if (options?.closeReview) reviewOpen.value = false
      const previous = data.value?.workspaces ?? []
      await refreshSnapshot()
      if (command === 'add_workspace') {
        const added = data.value?.workspaces.find(w => !previous.some(old => old.id === w.id))
        selectWorkspace(added?.id ?? data.value?.workspaces[0]?.id)
      } else if (!workspace.value && page.value !== 'manage') {
        selectWorkspace(data.value?.workspaces[0]?.id)
      }
      refreshCurrentDetail()
      if (result && typeof result === 'object' && 'message' in result) {
        notice.value = String((result as { message: unknown }).message)
      } else if (command === 'scan') {
        const latest = workspace.value?.history[0]
        notice.value = latest ? `本次扫描结果：${latest.summary}` : '本次扫描已完成，无新扫描记录'
      }
      return true
    } catch (reason) {
      error.value = String(reason)
      try {
        await refreshSnapshot()
        refreshCurrentDetail()
      } catch {
        // 保留原始错误提示
      }
      return false
    } finally {
      busyKey.value = ''
    }
  })
  return ok === true
}

function scanWorkspace(id: number) {
  return runMutation('scan', 'scan', { id })
}

function transition(action: string, key?: string) {
  if (!issue.value) return
  return runMutation(key || `transition:${action}`, 'transition_issue', { id: issue.value.id, action })
}

async function requestAnalyze(force: boolean) {
  const targetIssue = issue.value
  if (!targetIssue) return
  const targetId = targetIssue.id
  if (mutationLatch.busy) return
  const ok = await runMutation('analyze', 'analyze', {
    id: targetId,
    contextHash: contextPreview.value && contextPreview.value.id === targetId ? contextPreview.value.contextHash : '',
    force,
  })
  // 后端因上下文变化拒绝外发（或其它失败）后，自动把预览刷新为最新内容供用户核对；
  // 绝不自动重发请求，仍由用户核对新预览后再次点击确认。
  if (!ok && issueId.value === targetId) {
    loadDetailResources(targetId)
  }
}

async function ensureContextAndAnalyze(force: boolean) {
  const targetIssue = issue.value
  if (!targetIssue) return
  const targetId = targetIssue.id
  if (!contextPreview.value || contextPreview.value.id !== targetId) {
    // 预览尚未就绪时先读取一次预览并展示给用户；本次不自动发送，待用户核对预览后点击确认。
    if (issueId.value === targetId) {
      try {
        contextPreview.value = await invoke<ContextView>('issue_context', { id: targetId })
        contextError.value = ''
        notice.value = '已加载日志与源码外发预览，请核对后再次点击「AI 分析」确认发送。'
      } catch (e) {
        contextError.value = String(e)
      }
    }
    return
  }
  // 用户点击分析前若预览上下文已过期（如源码刚修改过），后端会拒绝外发并触发自动刷新预览，绝不静默重发。
  await requestAnalyze(force)
}

async function confirmApply() {
  if (!issue.value) return
  await runMutation('apply', 'apply_patch', { id: issue.value.id }, { closeReview: true })
}

async function confirmUndo() {
  if (!issue.value) return
  const ok = await runMutation('undo', 'undo_patch', { id: issue.value.id })
  if (ok) undoConfirmOpen.value = false
}

async function show(kind: typeof mode.value, item?: Workspace) {
  if (busyKey.value || !data.value) return
  mode.value = kind
  target.value = item
  error.value = ''
  draft.value = blankWorkspace()
  const { gateway, model } = data.value.settings
  prefs.value = { gateway, model, apiKey: '', clearKey: false }
  await nextTick()
  dialog.value?.showModal()
}

async function browse(field: 'dir' | 'logPath') {
  error.value = ''
  try {
    const path = await open(field === 'dir' ? { directory: true, title: '选择本地源码目录' }
      : { title: '选择本地日志文件', filters: [{ name: '日志文件', extensions: ['log'] }] })
    if (typeof path === 'string') {
      draft.value[field] = path
      if (field === 'dir' && !draft.value.name) draft.value.name = path.split(/[\\/]/).pop() || ''
    }
  } catch (reason) { error.value = String(reason) }
}

function submit() {
  if (mode.value === 'create') runMutation('add_workspace', 'add_workspace', { ...draft.value })
  else if (mode.value === 'settings') runMutation('settings', 'save_settings', { ...prefs.value, apiKey: prefs.value.clearKey ? '' : prefs.value.apiKey })
  else if (target.value) runMutation('delete_workspace', 'delete_workspace', { id: target.value.id })
}

function openReview() {
  if (issue.value) {
    patchLoader.load(issue.value.id, i => invoke<PatchCheck>('check_patch', { id: i }), val => { patchCheck.value = val })
  }
  reviewOpen.value = true
}

function shortcut(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    reviewOpen.value = false
    undoConfirmOpen.value = false
    return
  }
  if (event.key === '/' && !dialog.value?.open && !reviewOpen.value && search.value && event.target !== search.value) {
    event.preventDefault()
    search.value.focus()
  }
}

watch(issueId, id => {
  reviewOpen.value = false
  undoConfirmOpen.value = false
  notice.value = ''
  if (id === undefined) {
    contextLoader.clear()
    eventsLoader.clear()
    patchLoader.clear()
    contextPreview.value = null
    contextError.value = ''
    events.value = []
    patchCheck.value = null
    return
  }
  loadDetailResources(id)
})

onMounted(() => { refreshSnapshot().catch(e => { error.value = String(e) }); window.addEventListener('keydown', shortcut) })
onUnmounted(() => window.removeEventListener('keydown', shortcut))
</script>

<template>
  <aside>
    <div class="logo row"><Activity /><span>TraceKit</span></div>
    <div class="side-title row"><span>工作区</span><button title="新建工作区" aria-label="新建工作区" :disabled="!data || !!busyKey" @click="show('create')"><Plus /></button></div>
    <button v-for="(w, index) in data?.workspaces" :key="w.id" class="workspace" :class="{ active: selected === w.id && page !== 'manage' }" :title="w.name" @click="selectWorkspace(w.id)">
      <b class="mark" :class="'tone' + index % 3">{{ initials(w.name) }}</b><span class="truncate">{{ w.name }}</span><small v-if="counts.get(w.id)">{{ counts.get(w.id) }}</small>
    </button>
    <button class="manage" :class="{ active: page === 'manage' }" title="管理工作区" :disabled="!data" @click="issueId = undefined; page = 'manage'"><LayoutGrid /><span>管理工作区</span></button>
    <div class="settings"><button title="全局设置" :disabled="!data || !!busyKey" @click="show('settings')"><SlidersHorizontal /><span>全局设置</span></button></div>
  </aside>
  <main>
    <div v-if="error && !dialog?.open && !reviewOpen && !issue" class="error row" role="alert">{{ error }}<button class="push outline" :disabled="!!busyKey" @click="refreshSnapshot()">刷新列表</button></div>
    <div v-if="notice && !dialog?.open" class="notice row" role="status">{{ notice }}<button class="push" @click="notice = ''"><X /></button></div>
    <div v-if="!data" class="empty">正在读取工作区…</div>
    <template v-else-if="page === 'manage' || !workspace">
      <header class="row"><h1>管理工作区</h1><button class="primary push" :disabled="!!busyKey" @click="show('create')"><Plus />新建工作区</button></header>
      <section v-if="data.workspaces.length">
        <div v-for="(w, index) in data.workspaces" :key="w.id" class="project row">
          <button class="project-link" @click="selectWorkspace(w.id)"><b class="mark" :class="'tone' + index % 3">{{ initials(w.name) }}</b><span><strong>{{ w.name }}</strong><small>源码目录 · {{ w.dir }}</small><small>日志文件 · {{ w.logPath }}</small></span></button>
          <button class="danger push outline" :disabled="!!busyKey" @click="show('delete', w)"><Trash2 />删除</button>
        </div>
      </section>
      <div v-else class="empty"><FolderOpen /><h2>创建第一个工作区</h2><p>选择本地源码目录和 .log 文件，开始扫描日志并关联源码。</p><button class="primary" :disabled="!!busyKey" @click="show('create')"><Plus />新建工作区</button></div>
    </template>
    <template v-else>
      <header class="row">
        <b class="mark" :class="'tone' + data.workspaces.findIndex(w => w.id === selected) % 3">{{ initials(workspace.name) }}</b>
        <div class="identity"><div class="row"><h1 class="truncate" :title="workspace.name">{{ workspace.name }}</h1><span class="badge muted">版本无法确认</span></div>
          <small class="truncate" :title="workspace.dir">{{ workspace.dir }}</small>
        </div>
        <div class="push source"><span>手动扫描</span><small class="truncate" :title="workspace.logPath">{{ workspace.logPath }}</small></div>
        <button class="outline history" @click="page = page === 'history' ? 'list' : 'history'; issueId = undefined"><History />{{ page === 'history' ? '问题列表' : '扫描历史' }}</button>
        <button class="primary" :disabled="!!busyKey" @click="scanWorkspace(workspace.id)"><Play />{{ busyKey === 'scan' ? '扫描中…' : '立即扫描' }}</button>
      </header>

      <section v-if="page === 'history'">
        <div class="tools row"><h2>扫描历史</h2><small>{{ workspace.history.length }} 次</small></div>
        <div v-for="(record, index) in workspace.history" :key="index" class="row record">
          <History /><time>{{ date(record.time) }}</time><span>{{ record.summary }}</span>
          <span v-if="!record.complete" class="badge warn">非完整扫描</span>
        </div>
        <div v-if="!workspace.history.length" class="empty"><History />还没有扫描记录</div>
      </section>

      <section v-else-if="issue" class="detail">
        <div class="tools row detail-bar">
          <button class="outline" @click="closeIssue"><ArrowLeft />问题列表</button>
          <small>#{{ issue.id }}</small>
          <span class="badge" :class="statusTone(issue.status)">{{ issue.statusLabel }}</span>
          <div class="push row action-group">
            <template v-if="issue.status === 'open'">
              <button v-if="issue.hasPatch" class="primary" :disabled="!!busyKey" @click="openReview"><FileCode />审阅并应用补丁</button>
              <button class="outline" :disabled="!!busyKey" @click="transition('ignore')">忽略</button>
            </template>
            <template v-else-if="issue.status === 'applied'">
              <button class="primary" :disabled="!!busyKey" @click="transition('verify')"><Play />确认已部署，开始验证</button>
              <button class="outline" :disabled="!!busyKey" @click="undoConfirmOpen = true"><RotateCcw />撤销补丁</button>
            </template>
            <template v-else-if="issue.status === 'verifying'">
              <button class="primary" :disabled="!!busyKey" @click="scanWorkspace(workspace.id)"><Play />{{ busyKey === 'scan' ? '扫描中…' : '立即扫描验证' }}</button>
              <button class="outline" :disabled="!!busyKey" @click="transition('still_present')">问题仍存在</button>
              <button class="outline" :disabled="!!busyKey" @click="undoConfirmOpen = true"><RotateCcw />撤销补丁</button>
            </template>
            <template v-else-if="issue.status === 'likely_resolved'">
              <button class="primary" :disabled="!!busyKey" @click="transition('close')"><Check />确认已解决</button>
              <button class="outline" :disabled="!!busyKey" @click="transition('still_present')">问题仍存在</button>
              <button class="outline" :disabled="!!busyKey" @click="transition('verify')">继续观察</button>
            </template>
            <template v-else-if="issue.status === 'resolved' || issue.status === 'ignored'">
              <button class="outline" :disabled="!!busyKey" @click="transition('reopen')"><RotateCcw />重新打开</button>
            </template>
            <template v-else>
              <button class="outline" :disabled="!!busyKey" @click="transition('ignore')">忽略</button>
            </template>
          </div>
        </div>

        <div v-if="error" class="conflict-banner" role="alert">{{ error }}</div>
        <div v-if="issue.status === 'needs_review'" class="conflict-banner info-banner">
          同一文件的其它补丁已修改本地代码，此问题需要重新分析以基于最新代码生成补丁。可在下方点击「AI 分析」重新生成。
        </div>
        <div v-if="issue.status === 'applied'" class="phase-hint">补丁已写入本地文件（状态：待部署）。请自行部署到目标环境后点击「确认已部署，开始验证」；TraceKit 不会自动连接服务器部署。</div>
        <div v-if="issue.status === 'verifying'" class="phase-hint">正在观察日志（开始验证时的计数为基线）。完整扫描到文件末尾且未出现新的同类异常时会自动转为「疑似解决」。</div>

        <h1 class="detail-title">{{ issue.title }}</h1>
        <p>发生 {{ issue.count }} 次 · 首次发现 {{ date(issue.firstSeen) }} · 最近 {{ date(issue.lastSeen) }}<template v-if="issue.logTime"> · 日志时间 {{ issue.logTime }}</template></p>

        <!-- AI 分析与修复推荐 -->
        <div class="card ai-card">
          <div class="card-head">
            <h3 class="row"><Sparkles />AI 分析与修复推荐</h3>
            <div class="row wrap">
              <span v-if="issue.confidence !== null" class="badge">置信度 {{ issue.confidence }}%</span>
              <span v-if="analysisStale" class="badge warn">日志/源码在分析后已变化，建议重新分析</span>
            </div>
          </div>
          <p class="muted-text">结合下方预览中的脱敏日志与源码上下文定位根因并给出修复补丁。点击「AI 分析」即确认将当前预览内容发送至已配置网关。</p>
          <div class="row wrap action-line">
            <template v-if="canAnalyzeStatus(issue.status)">
              <button class="primary" :disabled="!!busyKey || !data.settings.gateway" @click="ensureContextAndAnalyze(false)" title="输入上下文未变化时直接复用上次结果，不重复调用模型">
                <Sparkles />{{ busyKey === 'analyze' ? 'AI 分析中…' : (issue.analysis ? 'AI 分析（未变化则复用）' : 'AI 分析（日志+源码）') }}
              </button>
              <button v-if="issue.analysis" class="outline" :disabled="!!busyKey || !data.settings.gateway" @click="ensureContextAndAnalyze(true)">
                <RefreshCw />强制重新分析（换方案）
              </button>
            </template>
            <span v-else class="badge muted">当前状态「{{ issue.statusLabel }}」下不可发起新分析</span>
            <button v-if="!data.settings.gateway" class="link" :disabled="!!busyKey" @click="show('settings')">请先配置 AI 网关<ChevronRight /></button>
          </div>
          <small>网关：{{ data.settings.gateway || '未配置' }} · 模型：{{ data.settings.model || '未配置' }}</small>

          <template v-if="issue.analysis">
            <div class="meta-grid">
              <div class="kv span-all"><b>结论摘要</b><p class="text-body">{{ issue.analysis }}</p></div>
              <div v-if="issue.rootCause" class="kv span-all"><b>根因定位</b><p class="text-body">{{ issue.rootCause }}</p></div>
              <div v-if="issue.suggestions.length" class="kv span-all">
                <b>修复建议</b>
                <ul class="sug-list"><li v-for="(s, idx) in issue.suggestions" :key="idx">{{ s }}</li></ul>
              </div>
              <div v-if="issue.verification" class="kv span-all"><b>验证建议</b><p class="text-body">{{ issue.verification }}</p></div>
            </div>
          </template>
          <div v-if="issue.patchError" class="conflict-banner">{{ issue.patchError }}</div>

          <!-- 推荐补丁卡片 -->
          <div v-if="issue.patch" class="patch-box">
            <div class="card-head">
              <h3 class="row"><FileCode />推荐补丁 · {{ issue.patch.relPath }}（第 {{ issue.patch.startLine }} 行附近）</h3>
              <span class="badge" :class="issue.patch.state === 'applied' ? '' : 'warn'">{{ issue.patch.state === 'applied' ? '已应用到本地' : '待审阅' }}</span>
            </div>
            <div v-if="patchCheck" class="row wrap patch-state">
              <small v-if="issue.status === 'open' && !patchCheck.canApply" class="danger">当前不可应用：{{ patchCheck.applyBlocker }}</small>
              <small v-else-if="issue.status === 'open' && patchCheck.canApply" class="ok-text">基线一致、原片段唯一匹配，可安全审阅应用</small>
            </div>
            <div class="row wrap action-line" v-if="issue.status === 'applied' || issue.status === 'verifying'">
              <button class="outline" :disabled="!!busyKey || (patchCheck ? !patchCheck.canUndo : false)" :title="patchCheck?.undoBlocker || ''" @click="undoConfirmOpen = true"><RotateCcw />撤销本地修改</button>
              <small v-if="patchCheck && !patchCheck.canUndo">{{ patchCheck.undoBlocker }}</small>
            </div>
          </div>
        </div>

        <!-- 外发内容预览：脱敏日志与源码片段 -->
        <div class="card">
          <div class="card-head">
            <h3 class="row"><ShieldCheck />将发送给模型的内容预览（已脱敏）</h3>
            <div class="row">
              <span class="badge muted">{{ contextPreview?.source.length || 0 }} 个源码片段</span>
              <button class="outline" :disabled="contextLoading" @click="issue && loadDetailResources(issue.id)"><RefreshCw />{{ contextLoading ? '读取中…' : '刷新预览' }}</button>
            </div>
          </div>
          <div v-if="contextError" class="conflict-banner">读取上下文失败：{{ contextError }}</div>
          <h4 class="sub-head">脱敏日志与上下文</h4>
          <pre>{{ contextPreview ? contextPreview.contextLogs || contextPreview.evidence : issue.evidence }}</pre>

          <h4 class="sub-head">关联源码片段（仅以下展示的片段会发送）</h4>
          <template v-if="contextPreview?.source.length">
            <div v-for="s in contextPreview.source" :key="s.path" class="src-block">
              <div class="row src-meta"><FileText /><strong>{{ s.path }}</strong><small>第 {{ s.startLine }}–{{ s.endLine }} 行</small></div>
              <pre class="src-pre">{{ s.content }}</pre>
            </div>
          </template>
          <p v-else class="muted-text">{{ contextLoading ? '正在从源码目录定位相关文件…' : '未匹配到可读源码片段，本次分析仅依据日志证据。可在源码目录中保留与堆栈对应的源文件结构以提升定位准确度。' }}</p>
          <ul v-if="contextPreview?.warnings.length" class="warn-list">
            <li v-for="(w, idx) in contextPreview.warnings" :key="idx">{{ w }}</li>
          </ul>
        </div>

        <!-- 处理记录时间线 -->
        <div class="card">
          <div class="card-head"><h3 class="row"><History />处理记录</h3><small>{{ events.length }} 条</small></div>
          <div class="ev-list">
            <div v-for="ev in events" :key="ev.id" class="ev-item">
              <time>{{ date(ev.time) }}</time>
              <span class="badge" :class="ev.kind === 'conflict' || ev.kind === 'analysis_failed' ? 'bad' : (ev.kind === 'apply' || ev.kind === 'analyze' || ev.kind === 'close' ? '' : 'muted')">{{ EVENT_LABELS[ev.kind] || ev.kind }}</span>
              <span>{{ ev.detail }}</span>
            </div>
            <p v-if="!events.length" class="muted-text">暂无处理记录</p>
          </div>
        </div>
      </section>

      <section v-else class="inbox">
        <p v-if="workspace.history[0] && !workspace.history[0].complete" class="badge warn">{{ workspace.history[0].summary }}</p>
        <div class="tools filter-tools">
          <div class="row wrap">
            <h2>问题列表</h2><small>{{ visible.length }} / {{ workspace.issues.length }} 项</small>
            <div class="chip-row push">
              <button v-for="opt in FILTER_OPTIONS" :key="opt.value" class="chip" :class="{ on: statusFilter === opt.value }" @click="statusFilter = opt.value">{{ opt.label }}</button>
            </div>
          </div>
          <div class="row wrap second-row">
            <label class="search row"><Search /><input ref="search" v-model="query" type="search" placeholder="搜索问题、证据、编号或状态" aria-label="搜索问题、证据、编号或状态"><kbd>/</kbd></label>
            <select v-model="statusFilter" aria-label="精确处理状态">
              <option v-for="opt in FILTER_OPTIONS" :key="opt.value" :value="opt.value">{{ opt.label }}（分组）</option>
              <option value="open">精确状态：待确认</option>
              <option value="applied">精确状态：待部署</option>
              <option value="verifying">精确状态：待验证</option>
              <option value="likely_resolved">精确状态：疑似解决</option>
              <option value="analysis_failed">精确状态：分析失败</option>
              <option value="needs_review">精确状态：需复核</option>
              <option value="regressed">精确状态：复发</option>
              <option value="resolved">精确状态：已解决</option>
              <option value="ignored">精确状态：已忽略</option>
            </select>
          </div>
        </div>
        <div class="issues">
          <div class="columns heading"><span>问题</span><span>AI 分析</span><span>处理状态</span><span>发生次数</span><span>最近扫描发现</span><span></span></div>
          <button v-for="item in visible" :key="item.id" class="columns ticket" @click="openIssue(item.id)">
            <span class="subject"><strong class="truncate">{{ item.title }}</strong><small class="truncate">#{{ item.id }}　·　{{ item.evidence }}</small></span>
            <span class="state" :class="{ ready: item.analysis }">{{ item.analysis ? '已分析' : '未分析' }}<small v-if="item.hasPatch">含补丁</small></span>
            <span class="badge" :class="statusTone(item.status)">{{ item.statusLabel }}</span>
            <span>{{ item.count }} 次</span><time>{{ date(item.lastSeen) }}</time><span class="more row">查看详情<ChevronRight /></span>
          </button>
          <div v-if="!visible.length" class="empty"><Inbox /><h3>{{ workspace.issues.length ? '没有符合条件的问题' : workspace.history.length ? '暂无问题' : '尚未扫描日志' }}</h3>
            <button v-if="query || statusFilter !== 'pending'" class="link" @click="query = ''; statusFilter = 'pending'">重置筛选查看待办问题</button>
            <p v-else>{{ workspace.logPath }}</p>
          </div>
        </div>
      </section>
    </template>
  </main>

  <!-- 审阅 diff 并应用弹窗 -->
  <div v-if="reviewOpen && issue?.patch" class="modal-mask" @click.self="reviewOpen = false">
    <div class="modal-box" role="dialog" aria-modal="true" aria-label="审阅补丁">
      <div class="modal-head row"><h2>审阅补丁并应用到本地</h2><button class="push" aria-label="关闭审阅" @click="reviewOpen = false"><X /></button></div>
      <div class="modal-body">
        <div class="row wrap">
          <strong>{{ issue.patch.relPath }}</strong>
          <small>起始行 {{ issue.patch.startLine }}</small>
          <span class="badge">+{{ reviewStats.added }} / -{{ reviewStats.removed }}</span>
        </div>
        <p class="muted-text review-tip">TraceKit 会先将原文件备份到应用数据目录（不在项目目录内生成备份文件），校验当前文件哈希与原始片段唯一匹配后原子替换写入；后续可随时撤销。</p>
        <div v-if="patchCheck && !patchCheck.canApply" class="conflict-banner">冲突阻断：{{ patchCheck.applyBlocker }}</div>
        <div class="diff-box">
          <div v-for="(line, idx) in reviewDiff" :key="idx" class="diff-row" :class="'diff-' + line.type">
            <span class="diff-ln">{{ line.oldLine || '' }}</span>
            <span class="diff-ln">{{ line.newLine || '' }}</span>
            <span class="diff-sign">{{ line.type === 'add' ? '+' : line.type === 'del' ? '-' : ' ' }}</span>
            <code>{{ line.text }}</code>
          </div>
        </div>
      </div>
      <div class="modal-foot">
        <button class="outline" :disabled="!!busyKey" @click="reviewOpen = false">取消</button>
        <button class="primary" :disabled="!!busyKey || !patchCheck?.canApply" @click="confirmApply"><Check />{{ busyKey === 'apply' ? '正在备份并写入…' : '确认备份并应用' }}</button>
      </div>
    </div>
  </div>

  <!-- 撤销确认弹窗 -->
  <div v-if="undoConfirmOpen && issue" class="modal-mask" @click.self="undoConfirmOpen = false">
    <div class="modal-box narrow" role="dialog" aria-modal="true" aria-label="撤销补丁确认">
      <div class="modal-head row"><h2>确认撤销本地修改？</h2><button class="push" aria-label="关闭" @click="undoConfirmOpen = false"><X /></button></div>
      <div class="modal-body">
        <p class="text-body">将使用应用前保存的备份恢复原文件内容。如果本地文件在应用补丁后又被其它工具修改，撤销会被拒绝以保护你的改动。</p>
        <div v-if="patchCheck && !patchCheck.canUndo" class="conflict-banner">{{ patchCheck.undoBlocker }}</div>
      </div>
      <div class="modal-foot">
        <button class="outline" :disabled="!!busyKey" @click="undoConfirmOpen = false">取消</button>
        <button class="primary destructive" :disabled="!!busyKey || (patchCheck ? !patchCheck.canUndo : false)" @click="confirmUndo"><RotateCcw />{{ busyKey === 'undo' ? '正在恢复…' : '确认撤销' }}</button>
      </div>
    </div>
  </div>

  <dialog ref="dialog" aria-labelledby="dialog-title" @cancel="busyKey && $event.preventDefault()" @close="prefs.apiKey = ''">
    <form @submit.prevent="submit">
      <div class="row"><h2 id="dialog-title">{{ titles[mode] }}</h2><button type="button" class="push" aria-label="关闭" :disabled="!!busyKey" @click="dialog?.close()"><X /></button></div>
      <template v-if="mode === 'create'">
        <label>工作区名称<input v-model.trim="draft.name" required autofocus placeholder="例如 order-api"></label>
        <label>本地源码目录<span class="row"><input v-model="draft.dir" required placeholder="选择或输入目录路径"><button type="button" class="outline" @click="browse('dir')"><FolderOpen />选择</button></span></label>
        <label>本地日志文件<span class="row"><input v-model="draft.logPath" required placeholder="选择或输入 .log 文件路径"><button type="button" class="outline" @click="browse('logPath')"><FileText />选择</button></span></label>
      </template>
      <template v-else-if="mode === 'settings'">
        <label>AI 网关地址<input v-model.trim="prefs.gateway" type="url" placeholder="https://…"></label>
        <label>模型名称<input v-model.trim="prefs.model" placeholder="输入模型标识"></label>
        <label>API Key <small>{{ data?.settings.hasKey ? '已保存 · 留空保留原密钥' : '未保存' }}</small><input v-model="prefs.apiKey" type="password" :disabled="prefs.clearKey" autocomplete="new-password" placeholder="输入新密钥"></label>
        <label v-if="data?.settings.hasKey" class="row"><input v-model="prefs.clearKey" type="checkbox" @change="prefs.apiKey = ''">清除已保存的密钥</label>
        <p class="row"><ShieldCheck />仅在你手动点击分析并预览后，发送脱敏日志与预览中展示的源码片段。密钥保存在系统凭据库。</p>
      </template>
      <p v-else>确认删除「{{ target?.name }}」及其问题、补丁记录和扫描历史？此操作无法撤销，不会删除本地源码和日志文件，已应用修改请先在详情页撤销。</p>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
      <footer class="row"><button type="button" class="outline push" :disabled="!!busyKey" @click="dialog?.close()">取消</button>
        <button class="primary" :class="{ destructive: mode === 'delete' }" :disabled="!!busyKey || (mode === 'create' && !draft.name)">{{ mode === 'delete' ? '确认删除' : mode === 'create' ? '创建工作区' : '保存设置' }}</button>
      </footer>
    </form>
  </dialog>
</template>
