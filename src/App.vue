<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import {
  Activity, ArrowLeft, Check, ChevronRight, FileText, FolderOpen, History, Inbox,
  LayoutGrid, Play, Plus, RotateCcw, Search, ShieldCheck, SlidersHorizontal,
  Sparkles, Trash2, X,
} from 'lucide-vue-next'
import { filterIssues, type Issue, type Status } from './issues'

interface Workspace {
  id: number
  name: string
  dir: string
  logPath: string
  issues: Issue[]
  history: { time: number; summary: string }[]
}
interface Snapshot {
  workspaces: Workspace[]
  settings: { gateway: string; model: string; hasKey: boolean }
}

const data = ref<Snapshot>()
const selected = ref<number>()
const workspace = computed(() => data.value?.workspaces.find(w => w.id === selected.value))
const issueId = ref<number>()
const issue = computed(() => workspace.value?.issues.find(i => i.id === issueId.value))
const page = ref<'list' | 'history' | 'manage'>('list')
const query = ref('')
const status = ref<Status>('open')
const visible = computed(() => filterIssues(workspace.value?.issues ?? [], query.value, status.value))
const counts = computed(() => new Map(data.value?.workspaces.map(w => [w.id, filterIssues(w.issues).length])))
const busy = ref('')
const error = ref('')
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

function select(id?: number) {
  selected.value = id
  page.value = 'list'
  issueId.value = undefined
  status.value = 'open'
  query.value = ''
}

async function run(command = 'snapshot', args?: Record<string, unknown>) {
  if (busy.value) return
  busy.value = command
  error.value = ''
  try {
    if (command !== 'snapshot') {
      await invoke<void>(command, args)
      dialog.value?.close()
    }
    const previous = data.value?.workspaces ?? []
    const fresh = await invoke<Snapshot>('snapshot')
    data.value = fresh
    if (command === 'add_workspace') {
      const added = fresh.workspaces.find(w => !previous.some(old => old.id === w.id))
      select(added?.id ?? fresh.workspaces[0]?.id)
    } else if (!workspace.value) select(fresh.workspaces[0]?.id)
    if (command === 'scan') select(selected.value)
  } catch (reason) {
    error.value = String(reason)
  } finally {
    busy.value = ''
  }
}

async function show(kind: typeof mode.value, item?: Workspace) {
  if (busy.value || !data.value) return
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
  if (mode.value === 'create') run('add_workspace', { ...draft.value })
  else if (mode.value === 'settings') run('save_settings', { ...prefs.value, apiKey: prefs.value.clearKey ? '' : prefs.value.apiKey })
  else if (target.value) run('delete_workspace', { id: target.value.id })
}

function shortcut(event: KeyboardEvent) {
  if (event.key === '/' && !dialog.value?.open && search.value && event.target !== search.value) {
    event.preventDefault()
    search.value.focus()
  }
}
onMounted(() => { run(); window.addEventListener('keydown', shortcut) })
onUnmounted(() => window.removeEventListener('keydown', shortcut))
</script>

<template>
  <aside>
    <div class="logo row"><Activity /><span>TraceKit</span></div>
    <div class="side-title row"><span>工作区</span><button title="新建工作区" aria-label="新建工作区" :disabled="!data || !!busy" @click="show('create')"><Plus /></button></div>
    <button v-for="(w, index) in data?.workspaces" :key="w.id" class="workspace" :class="{ active: selected === w.id && page !== 'manage' }" :title="w.name" :disabled="!!busy" @click="select(w.id)">
      <b class="mark" :class="'tone' + index % 3">{{ initials(w.name) }}</b><span class="truncate">{{ w.name }}</span><small v-if="counts.get(w.id)">{{ counts.get(w.id) }}</small>
    </button>
    <button class="manage" :class="{ active: page === 'manage' }" title="管理工作区" :disabled="!data || !!busy" @click="page = 'manage'"><LayoutGrid /><span>管理工作区</span></button>
    <div class="settings"><button title="全局设置" :disabled="!data || !!busy" @click="show('settings')"><SlidersHorizontal /><span>全局设置</span></button></div>
  </aside>
  <main>
    <div v-if="error && !dialog?.open" class="error row" role="alert">{{ error }}<button class="push" :disabled="!!busy" @click="run()">刷新</button></div>
    <div v-if="!data" class="empty">{{ busy ? '正在读取工作区…' : '无法读取工作区，请在 TraceKit 桌面应用中重试。' }}</div>
    <template v-else-if="page === 'manage' || !workspace">
      <header class="row"><h1>管理工作区</h1><button class="primary push" :disabled="!!busy" @click="show('create')"><Plus />新建工作区</button></header>
      <section v-if="data.workspaces.length">
        <div v-for="(w, index) in data.workspaces" :key="w.id" class="project row">
          <button class="project-link" :disabled="!!busy" @click="select(w.id)"><b class="mark" :class="'tone' + index % 3">{{ initials(w.name) }}</b><span><strong>{{ w.name }}</strong><small>源码目录 · {{ w.dir }}</small><small>日志文件 · {{ w.logPath }}</small></span></button>
          <button class="danger push" :disabled="!!busy" @click="show('delete', w)"><Trash2 />删除</button>
        </div>
      </section>
      <div v-else class="empty"><FolderOpen /><h2>创建第一个工作区</h2><p>选择本地源码目录和 .log 文件，开始扫描日志。</p><button class="primary" :disabled="!!busy" @click="show('create')"><Plus />新建工作区</button></div>
    </template>
    <template v-else>
      <header class="row">
        <b class="mark" :class="'tone' + data.workspaces.findIndex(w => w.id === selected) % 3">{{ initials(workspace.name) }}</b>
        <div class="identity"><div class="row"><h1 class="truncate" :title="workspace.name">{{ workspace.name }}</h1><span class="badge warn">版本无法确认</span></div>
          <small class="truncate" :title="workspace.dir">{{ workspace.dir }}</small>
        </div>
        <div class="push source"><span>手动扫描</span><small class="truncate" :title="workspace.logPath">{{ workspace.logPath }}</small></div>
        <button class="outline history" :disabled="!!busy" @click="page = page === 'history' ? 'list' : 'history'; issueId = undefined"><History />{{ page === 'history' ? '问题列表' : '扫描历史' }}</button>
        <button class="primary" :disabled="!!busy" @click="run('scan', { id: workspace.id })"><Play />{{ busy === 'scan' ? '扫描中…' : '立即扫描' }}</button>
      </header>
      <section v-if="page === 'history'">
        <div class="tools row"><h2>扫描历史</h2><small>{{ workspace.history.length }} 次</small></div>
        <div v-for="(record, index) in workspace.history" :key="index" class="row record"><History /><time>{{ date(record.time) }}</time>{{ record.summary }}</div>
        <div v-if="!workspace.history.length" class="empty"><History />还没有扫描记录</div>
      </section>
      <section v-else-if="issue" class="detail">
        <div class="tools row"><button class="outline" :disabled="!!busy" @click="issueId = undefined"><ArrowLeft />问题列表</button><small>#{{ issue.id }}</small><span class="badge" :class="{ warn: !issue.resolved }">{{ issue.resolved ? '已解决' : '待处理' }}</span>
          <button class="outline push" :disabled="!!busy" @click="run('resolve_issue', { id: issue.id, resolved: !issue.resolved })"><RotateCcw v-if="issue.resolved" /><Check v-else />{{ issue.resolved ? '重新打开' : '标记已解决' }}</button>
        </div>
        <h1>{{ issue.title }}</h1><p>发生 {{ issue.count }} 次　·　最近扫描发现 {{ date(issue.lastSeen) }}</p>
        <h3 class="row"><FileText />脱敏证据</h3><pre>{{ issue.evidence }}</pre>
        <div class="ai row"><div><h3 class="row"><Sparkles />AI 分析</h3><p>自动脱敏可能遗漏，请核对上方证据后再发送。不会发送源码。</p><small>{{ data.settings.gateway || '请先配置网关' }} · {{ data.settings.model }}</small></div>
          <button class="primary push" :disabled="!!busy || !data.settings.gateway" @click="run('analyze', { id: issue.id, preview:issue.evidence, gateway:data.settings.gateway, model:data.settings.model })"><Sparkles />{{ busy === 'analyze' ? '分析中…' : issue.analysis ? '重新分析' : '请求 AI 分析' }}</button>
        </div>
        <pre v-if="issue.analysis" class="analysis">{{ issue.analysis }}</pre>
        <button v-else class="link" :disabled="!!busy" @click="show('settings')">查看网关和模型设置<ChevronRight /></button>
      </section>
      <section v-else class="inbox">
        <p v-if="workspace.history[0]?.summary.includes('未读日志') || workspace.history[0]?.summary.includes('等待换行')" class="badge warn">{{ workspace.history[0].summary }}</p>
        <div class="tools row"><h2>问题列表</h2><small>{{ visible.length }} 项</small>
          <label class="search row push"><Search /><input ref="search" v-model="query" type="search" placeholder="搜索问题、证据或编号" aria-label="搜索问题、证据或编号"><kbd>/</kbd></label>
          <select v-model="status" aria-label="处理状态"><option value="open">隐藏已解决</option><option value="all">全部问题</option><option value="resolved">仅已解决</option></select>
        </div>
        <div class="issues">
          <div class="columns heading"><span>问题</span><span>AI 分析</span><span>处理状态</span><span>发生次数</span><span>最近扫描发现</span></div>
          <button v-for="item in visible" :key="item.id" class="columns ticket" :disabled="!!busy" @click="issueId = item.id">
            <span class="subject"><strong class="truncate">{{ item.title }}</strong><small class="truncate">#{{ item.id }}　·　{{ item.evidence }}</small></span>
            <span class="state" :class="{ ready: item.analysis }">{{ item.analysis ? '已分析' : '未分析' }}</span>
            <span class="badge" :class="{ warn: !item.resolved }">{{ item.resolved ? '已解决' : '待处理' }}</span>
            <span>{{ item.count }} 次</span><time>{{ date(item.lastSeen) }}</time><span class="more row">查看详情<ChevronRight /></span>
          </button>
          <div v-if="!visible.length" class="empty"><Inbox /><h3>{{ workspace.issues.length ? '没有符合条件的问题' : workspace.history.length ? '暂无问题' : '尚未扫描日志' }}</h3>
            <button v-if="query || status !== 'all' && workspace.issues.length" class="link" @click="query = ''; status = 'all'">查看全部问题</button>
            <p v-else>{{ workspace.logPath }}</p>
          </div>
        </div>
      </section>
    </template>
  </main>
  <dialog ref="dialog" aria-labelledby="dialog-title" @cancel="busy && $event.preventDefault()" @close="prefs.apiKey = ''">
    <form @submit.prevent="submit">
      <div class="row"><h2 id="dialog-title">{{ titles[mode] }}</h2><button type="button" class="push" aria-label="关闭" :disabled="!!busy" @click="dialog?.close()"><X /></button></div>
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
        <p class="row"><ShieldCheck />仅在手动请求 AI 分析时发送脱敏证据。请确认网关可信。</p>
      </template>
      <p v-else>确认删除「{{ target?.name }}」及其问题和扫描历史？此操作无法撤销，不会删除本地源码和日志文件。</p>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
      <footer class="row"><button type="button" class="outline push" :disabled="!!busy" @click="dialog?.close()">取消</button>
        <button class="primary" :class="{ destructive: mode === 'delete' }" :disabled="!!busy || (mode === 'create' && !draft.name)">{{ mode === 'delete' ? '确认删除' : mode === 'create' ? '创建工作区' : '保存设置' }}</button>
      </footer>
    </form>
  </dialog>
</template>
