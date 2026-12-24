<script setup lang="ts">
import { computed, nextTick, onMounted, onBeforeUnmount, ref, watch } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { PencilLine, Link2, Layers3, Clock3, ShieldCheck, Radio, Route, CircleCheck } from 'lucide-vue-next'
import { LayoutDashboard, Waypoints, FolderOpen, ListFilter, Activity, ScrollText, Settings2, ArrowDownLeft, ArrowUpRight, Power, Plus, RefreshCw, ChevronRight, Check, X, AlertCircle, LockKeyhole, Trash2, Globe2, FileText, Server, Search, Network, Upload, Laptop, Waves, CheckCircle2, LoaderCircle, CircleHelp, Cable, ArrowRight, Shield, PowerOff, PanelLeftClose, Database, Monitor, EthernetPort, Download, Copy, Filter, XCircle } from 'lucide-vue-next'
import Chart from './Chart.vue'
import Waterlight from './Waterlight.vue'
import NodePanel from './NodePanel.vue'
import { useUpdates } from './updates'
import { results as latencyResults, expandedGroups } from './latency'
import { call, native, size, duration, stamp, empty, type State, type Mode, type Group, type Profile } from './api'

const tabs=[
  {name:'概览',icon:LayoutDashboard,desc:'查看本机代理状态和实时流量'},
  {name:'代理节点',icon:Waypoints,desc:'查看延迟，选择策略组中的出站节点'},
  {name:'配置管理',icon:FolderOpen,desc:'管理本地配置和 HTTPS 订阅'},
  {name:'分流规则',icon:ListFilter,desc:'查看生效顺序，规则模式下从上到下匹配'},
  {name:'连接',icon:Activity,desc:'显示最近采样的前 250 条活动连接'},
  {name:'运行日志',icon:ScrollText,desc:'记录本次会话的客户端事件，最多保留 200 条'},
  {name:'设置',icon:Settings2,desc:'管理启动、网络、安全与软件更新'}
]
const modes:Record<Mode,string>={rule:'规则',global:'全局',direct:'直连'}
const state=ref<State>({...empty}),page=ref(0),loaded=ref(false),busy=ref(''),fail=ref(''),message=ref('')
const groups=ref<Group[]>([]),rules=ref<string[]>([]),port=ref(7890),filter=ref('')
const active=computed(()=>state.value.profiles.find(p=>p.id===state.value.active))
const orderedProfiles=computed(()=>[...state.value.profiles].sort((a,b)=>Number(b.id===state.value.active)-Number(a.id===state.value.active)))
const editId=ref(0),replaceUrl=ref(false),editNameInput=ref<HTMLInputElement>()
const editing=computed(()=>state.value.profiles.find(p=>p.id===editId.value))
const editingActive=computed(()=>state.value.running&&state.value.active===editId.value)
const editedName=computed(()=>form.value.name.trim())
const editProblem=computed(()=>{
  if(!editedName.value)return '请填写配置名称'
  if(state.value.profiles.some(p=>p.id!==editId.value&&p.name===editedName.value))return '已有同名配置，请更换名称'
  if(replaceUrl.value&&!form.value.url.trim().startsWith('https://'))return '请输入新的 HTTPS 订阅地址'
  return ''
})
const mainArea=ref<HTMLElement>()
const modal=ref(''),form=ref({name:'',url:'',yaml:''}),source=ref<'file'|'url'>('file'),removeId=ref(0)
const previous=ref<number[]>([]),points=ref<number[][]>([]),speed=computed(()=>points.value.at(-1)||[0,0])
const timeLabel=computed(()=>state.value.running?duration(state.value.uptime):'00:00:00')
const status=computed(()=>!native?'浏览器预览':!loaded.value?'正在连接':!state.value.hasCore?'缺少核心':state.value.running?'运行中':'已停止')
const search=(s:string)=>s.toLowerCase().includes(filter.value.trim().toLowerCase())
const networkFilter=ref<'all'|'tcp'|'udp'>('all')
const rows=computed(()=>state.value.metrics?.rows.filter(x=>{
  const matchesNetwork=networkFilter.value==='all'||(x.network||'').toLowerCase()===networkFilter.value
  return matchesNetwork&&search([x.host,x.rule,x.via,x.network].join(' '))
})||[])
let tick:number,toast:number,pending=false
function notify(s:string){message.value=s;window.clearTimeout(toast);toast=window.setTimeout(()=>message.value='',3000)}
async function extra(){
  if(!native)return
  if(page.value===1)await loadGroups()
  if(page.value===3)rules.value=await call<string[]>('rules')
}
let groupRequest=0
async function loadGroups(){
  const session=state.value.session, request=++groupRequest
  if(!session){groups.value=[];return}
  const next=await call<Group[]>('groups')
  if(request===groupRequest&&state.value.session===session)groups.value=next
}
function updateGroups(){if(!hidden.value)loadGroups().catch(e=>fail.value=String(e))}
function chooseNode(group:string,node:string){void run('select',{group,node},'已切换节点')}
async function refresh(full=false){
  if(!native)return
  const result=await call<State>('state',{details:page.value===4})
  const changed=result.session!==state.value.session
  if(changed){points.value=[];previous.value=[]}
  const now=Date.now(),m=result.metrics,last=previous.value
  if(m){
    if(last.length&&now-last[2]>600){
      const dt=(now-last[2])/1000
      if(dt>2.5)points.value=[]
      points.value=[...points.value.slice(-59),[Math.max(0,(m.down-last[0])/dt),Math.max(0,(m.up-last[1])/dt)]]
    }
    if(!last.length||now-last[2]>600)previous.value=[m.down,m.up,now]
  }else{points.value=[];previous.value=[]}
  if(changed||!result.running){
    groups.value=[]
    latencyResults.clear()
    expandedGroups.clear()
  }
  if(!loaded.value||result.port!==state.value.port)port.value=result.port
  state.value=result;loaded.value=true
  if(full||changed&&page.value===1)await extra()
}
async function poll(){
  if(pending||busy.value||hidden.value||!native)return
  pending=true
  try{await refresh()}catch(e){fail.value=String(e)}
  finally{pending=false}
}
async function run(op:string,args:Record<string,unknown>={},done=''){
  if(!native||busy.value)return false
  fail.value='';busy.value=op
  try{
    await call(op,args)
    close()
    await refresh(true)
    if(done)notify(done)
    return true
  }catch(e){
    if(op==='tun'||op==='stop'||op==='autostart'){
      try{await refresh(true)}catch{/* Retain the actionable error from the operation. */}
    }
    fail.value=String(e)
    return false
  }
  finally{busy.value=''}
}
async function updateAndStart(){
  const profile=active.value
  if(!profile?.subscription||state.value.running)return
  if(!await run('refresh',{id:profile.id}))return
  if(state.value.active===profile.id&&!state.value.running)
    await run('start',{},'已更新订阅并启动核心')
}
function close(){modal.value='';fail.value='';form.value={name:'',url:'',yaml:''};editId.value=0;replaceUrl.value=false}
function add(){source.value='url';modal.value='add';fail.value=''}
async function editProfile(p:Profile){
  if(p.id===1||busy.value)return
  editId.value=p.id
  form.value={name:p.name,url:'',yaml:''}
  replaceUrl.value=false
  modal.value='edit';fail.value=''
  await nextTick()
  editNameInput.value?.select()
}
function saveEdit(){
  if(!editing.value||editProblem.value||busy.value)return
  if(replaceUrl.value&&(!editing.value.subscription||editingActive.value))return
  const args:Record<string,unknown>={id:editId.value,name:editedName.value}
  if(replaceUrl.value)args.url=form.value.url.trim()
  else if(editedName.value===editing.value.name)return
  void run('edit',args,replaceUrl.value?'已更新订阅地址和配置':'已修改配置名称')
}
function safeFileName(name:string){
  return (name.trim().replace(/[<>:"/\\|?*\x00-\x1f]/g,'_').slice(0,80)||'light-rocket-profile')+'.yaml'
}
async function exportProfile(p:Profile){
  if(!native||busy.value)return
  fail.value='';busy.value='export'
  try{
    const yaml=await call<string>('export',{id:p.id})
    const blob=new Blob([yaml],{type:'text/yaml;charset=utf-8'})
    const url=URL.createObjectURL(blob)
    const link=document.createElement('a')
    link.href=url;link.download=safeFileName(p.name);link.click()
    window.setTimeout(()=>URL.revokeObjectURL(url),1000)
    notify('已导出配置 YAML')
  }catch(e){fail.value=String(e)}
  finally{busy.value=''}
}
function duplicateProfile(p:Profile){
  if(!native||busy.value)return
  void run('duplicate',{id:p.id,name:availableName(p.name+' 副本')},'已复制配置')
}
function closeAllConnections(){
  if(!state.value.metrics?.count||busy.value)return
  if(window.confirm(`确定关闭当前 ${state.value.metrics.count} 条活动连接吗？`))
    void run('close-all',{},'已关闭全部连接')
}
function availableName(base:string){
  const names=new Set(state.value.profiles.map(p=>p.name))
  const stem=Array.from(base.trim()).slice(0,54).join('')||'本地配置'
  if(!names.has(stem))return stem
  let n=2
  while(names.has(stem+' '+n))n++
  return stem+' '+n
}
const suggestedName=computed(()=>availableName(source.value==='url'?'我的订阅':'本地配置'))
const reading=ref(false)
async function fileChanged(e:Event){
  const input=e.target as HTMLInputElement
  const f=input.files?.[0]
  if(!f)return
  input.value=''
  const draft=form.value
  draft.yaml=''
  if(f.size>8388608){fail.value='文件不能超过 8 MiB';return}
  reading.value=true
  try{
    const bytes=new Uint8Array(await f.arrayBuffer())
    if(draft!==form.value || source.value!=='file')return
    const encoding=bytes[0]===255&&bytes[1]===254?'utf-16le':bytes[0]===254&&bytes[1]===255?'utf-16be':'utf-8'
    draft.yaml=new TextDecoder(encoding,{fatal:true}).decode(bytes)
    draft.name=availableName(f.name.replace(/\.(ya?ml|txt|json)$/i,''))
    fail.value=''
  }catch{if(draft===form.value)fail.value='无法读取文件，请使用 UTF-8 或带标记的 UTF-16 文本'}
  finally{reading.value=false}
}
function save(){
  const {name,url,yaml}=form.value
  const label=name.trim()||suggestedName.value
  if(state.value.profiles.some(p=>p.name===label)){fail.value='已有同名配置，请换一个名称，或更新原订阅';return}
  run('add',{name:label,url:source.value==='url'?url:'',yaml:source.value==='file'?yaml:''},
    state.value.running?'导入成功。停止核心后可点「使用」':'导入成功，点「使用」切换配置')
}
function toggleSystem(){if(state.value.system)run('system',{on:false});else modal.value='system'}
const tunHint=computed(()=>busy.value==='tun'?'正在切换核心，请稍候…'
  :state.value.tun?'虚拟网卡已启用，停止核心后自动关闭。'
  :!state.value.running?'请先启动代理核心。'
  :state.value.system?'请先关闭 Light Rocket 的系统代理。'
  :'让不使用系统代理的应用也能按当前模式转发。')
const allowTun=computed(()=>native&&!busy.value&&state.value.running&&(!state.value.system||state.value.tun))
function toggleTun(){
  if(!allowTun.value)return
  fail.value=''
  if(state.value.tun)void run('tun',{on:false},'TUN 已关闭，普通核心已启动')
  else modal.value='tun'
}
function toggleAutostart(){
  if(state.value.autostart===null)return
  void run('autostart',{on:!state.value.autostart},state.value.autostart?'已关闭登录自启':'已开启登录自启')
}
function setCloseAction(action:'tray'|'exit'){
  if(action!==state.value.closeAction)void run('close-action',{action},action==='tray'?'关闭窗口时收至托盘':'关闭窗口时停止核心并退出')
}
async function manualRefresh(){try{fail.value='';await refresh(true)}catch(e){fail.value=String(e)}}
const motionKey='rill.animatedBackground'
const animated=ref(true),pageHidden=ref(document.hidden),inTray=ref(native)
const hidden=computed(()=>pageHidden.value||inTray.value)
const {automatic,available,checking,checkError,summary,progress,progressText,toggleUpdates,checkUpdate,
  showUpdate,skipUpdate,installUpdate}=useUpdates(hidden,loaded,modal,busy,fail,notify)
const quiet=window.matchMedia('(prefers-reduced-motion: reduce), (prefers-reduced-transparency: reduce)')
const reduced=ref(quiet.matches)
try{animated.value=localStorage.getItem(motionKey)!=='off'}catch{/* Private storage may be unavailable. */}
function syncMotion(){reduced.value=quiet.matches}
function toggleMotion(){
  animated.value=!animated.value
  try{localStorage.setItem(motionKey,animated.value?'on':'off')}
  catch{notify('动态背景偏好仅在本次运行中生效')}
}
function visible(){
  pageHidden.value=document.hidden
  if(!hidden.value)void poll()
}
let unlisten:UnlistenFn|undefined, disposed=false
async function trackWindow(){
  if(!native)return
  // A login launch can start hidden before the webview subscribes.
  let received=false
  try{
    const stop=await listen<boolean>('rill-visibility',({payload})=>{
      received=true
      inTray.value=!payload
      visible()
    })
    if(disposed){stop();return}
    unlisten=stop
    const shown=await getCurrentWindow().isVisible()
    if(!received)inTray.value=!shown
  }catch{
    // Fall back to the page visibility API if the native bridge is unavailable.
    if(!received)inTray.value=false
  }
  if(!disposed&&!received)visible()
}
watch(modal,async value=>{if(value){message.value='';await nextTick();if(value!=='edit')document.querySelector<HTMLElement>('.dialog')?.focus()}})
watch(page,()=>{message.value='';mainArea.value?.scrollTo(0,0);filter.value='';fail.value='';extra().catch(e=>fail.value=String(e));void poll()})
onMounted(()=>{
  document.addEventListener('visibilitychange',visible)
  quiet.addEventListener('change',syncMotion)
  void trackWindow()
  tick=window.setInterval(poll,1000)
})
onBeforeUnmount(()=>{
  disposed=true
  unlisten?.()
  clearInterval(tick)
  clearTimeout(toast)
  document.removeEventListener('visibilitychange',visible)
  quiet.removeEventListener('change',syncMotion)
})
</script>

<template>
<div class="shell" @keydown.esc="!busy&&close()">
  <Waterlight :paused="hidden||!animated||reduced"/>
  <aside :inert="!!modal">
    <div class="brand">
      <img src="../src-tauri/icons/light-rocket.svg" width="30" height="30" alt="" />
      <span>Light Rocket</span>
    </div>
    <div class="nav-title">工作区</div>
    <nav>
      <template v-for="(tab,i) in tabs" :key="tab.name">
        <div class="nav-title" v-if="i===4">诊断与管理</div>
        <button :aria-current="i===page?'page':undefined" :class="{chosen:i===page}" @click="page=i"><component :is="tab.icon" :size="18"/>{{tab.name}}<small aria-hidden="true" v-if="i===4&&state.running">{{state.metrics?.count}}</small></button>
      </template>
    </nav>
    <div class="aside-end">
      <div class="aside-status">
        <div class="aside-status-label"><span class="dot" :class="{green:state.running}"></span>{{state.tun?'TUN 已接管':status}}</div>
        <div class="aside-speed" aria-label="实时网速">
          <div class="speed-row speed-row-down">
            <span class="speed-icon"><ArrowDownLeft/></span>
            <span class="speed-label">下行</span>
            <strong>{{size(speed[0])}}<em>/s</em></strong>
          </div>
          <div class="speed-row speed-row-up">
            <span class="speed-icon"><ArrowUpRight/></span>
            <span class="speed-label">上行</span>
            <strong>{{size(speed[1])}}<em>/s</em></strong>
          </div>
        </div>
      </div>
    </div>
  </aside>
  <main ref="mainArea" :inert="!!modal">
    <header>
      <div class="header-copy"><h1>{{tabs[page].name}}<span v-if="page===1&&state.running" :class="['mode-label',state.mode]"><Route/>{{modes[state.mode]}}模式</span></h1>
        <p v-if="page===1&&state.running&&active" class="context-line"><FolderOpen/><span :title="active.name">{{active.name}}</span> · {{active.count}} 个节点</p>
        <p v-else-if="page===2">{{state.profiles.length}} 份配置 · {{state.profiles.filter(p=>p.subscription).length}} 个 HTTPS 订阅</p>
        <p v-else>{{tabs[page].desc}}</p>
      </div>
      <button v-if="page===2" class="primary" :disabled="!!busy||!state.hasCore" @click="add"><Plus/>导入配置</button>
      <button v-else-if="page===5" :disabled="!!busy||!state.logs.length" @click="run('clear')"><Trash2/>清空日志</button>
      <button v-else-if="page===1||page===3||page===4" :disabled="!!busy||!native" @click="manualRefresh"><RefreshCw/>刷新</button>
      <div v-else-if="page===0" class="version"><EthernetPort/>127.0.0.1:{{state.port}}</div>
      <button v-else-if="page===6" class="version motion-toggle" role="switch" aria-label="动态背景"
        :aria-checked="animated&&!reduced" :disabled="reduced" @click="toggleMotion"
        :title="reduced?'已跟随系统减少动画或透明效果':animated?'暂停彩带动画':'让背景彩带流动'">
        <Waves/>动态背景<span aria-hidden="true"></span>
      </button>
      <div v-else class="version"><Laptop/> Windows · x64</div>
    </header>
    <div class="warning" role="alert" v-if="fail&&!modal"><AlertCircle/>{{fail}}<button class="plain" @click="fail=''"><X/></button></div>
    <div class="warning" v-if="!native"><AlertCircle/>此页面仅展示界面。请从 Windows 桌面程序启动以连接本地核心。</div>
    <div class="warning" v-else-if="loaded&&!state.hasCore"><AlertCircle/>未找到 mihomo.exe，请检查安装包中的 resources 目录。</div>
    <div class="warning" v-if="state.temporary"><AlertCircle/>Windows 数据保护不可用，正在使用临时会话。配置和选择将在退出时丢弃。</div>
    <div class="warning" v-if="state.unreachable"><AlertCircle/>核心控制接口暂时无响应。可停止后重新启动。</div>
    <section v-if="page===0" class="stack">
      <div class="hero">
        <div class="hero-left">
          <div class="headline"><span class="halo" :class="{on:state.running}"><Power :size="25"/></span>
            <div><h2>{{state.running?'代理核心运行中':'代理核心未启动'}}</h2><p>{{busy==='tun'?'正在切换核心…':state.running?timeLabel+'  ·  '+(state.tun?'TUN 已开启':state.system?'系统代理已开启':'仅本机端口'):'启动后可设置接入方式'}}</p></div>
          </div>
          <div class="hero-btns">
            <button :class="state.running?'stop':'primary'" :disabled="!state.hasCore||!!busy" @click="run(state.running?'stop':'start')">
              <LoaderCircle class="spin" v-if="busy==='start'||busy==='stop'"/><Power v-else/>{{busy==='start'?'启动中…':state.running?'停止核心':'启动核心'}}
            </button>
            <button class="ghost" :title="active?.name" @click="page=2"><FolderOpen/><span>{{active?.name||'配置管理'}}</span><ChevronRight/></button>
          </div>
        </div>
        <div class="hero-right">
          <div class="pair" :title="state.tun?'请先关闭 TUN 模式':!state.running?'请先启动核心':'使用 Windows 系统代理'"><span><Monitor/>系统代理</span><button role="switch" aria-label="系统代理" :aria-checked="state.system" :class="['switch',{enabled:state.system}]" @click="toggleSystem" :disabled="!!busy||state.tun||(!state.running&&!state.system)"><i></i></button></div>
          <div class="pair" :title="tunHint"><span><Shield/>TUN 模式</span><button role="switch" aria-label="TUN 模式" :aria-checked="!!state.tun" :class="['switch',{enabled:state.tun}]" @click="toggleTun" :disabled="!allowTun"><i></i></button></div>
          <div class="pair"><span><Route/>转发模式</span><div class="seg"><button v-for="(n,k) in modes" :key="k" :disabled="!!busy||!native" :aria-pressed="state.mode===k" :class="{sel:state.mode===k}" @click="run('mode',{mode:k})">{{n}}</button></div></div>
        </div>
      </div>
      <div v-if="active?.subscription&&!state.running" class="hint pair update-network">
        <span>启动核心会使用已保存的配置。需要最新节点时，可先更新订阅。</span>
        <button :disabled="!!busy||!state.hasCore" @click="updateAndStart"><RefreshCw :class="{spin:busy==='refresh'}"/>{{busy==='refresh'?'更新中…':'更新订阅并启动'}}</button>
      </div>
      <div v-else-if="state.running&&state.mode==='direct'&&active?.count" class="hint">当前为直连模式。日常流量不会经过远程节点。如需按订阅分流，请选择「规则」。</div>
      <div class="tiles">
        <div class="card metric" v-for="(n,i) in ['下载速率','上传速率','活动连接']" :key="n">
          <div><div class="label">{{n}}</div><div class="big">{{i===2?(state.metrics?.count||0):size(speed[i]).split(' ')[0]}}<small>{{i===2?'条':size(speed[i]).split(' ')[1]+'/s'}}</small></div></div>
          <span :class="'badge color'+i"><component :is="[ArrowDownLeft,ArrowUpRight,Network][i]" :size="21"/></span>
        </div>
      </div>
      <div class="card flow">
        <div class="pair"><h3>流量趋势</h3><div class="legend"><span><i/>下载</span><span><i/>上传</span><em>近 60 秒</em></div></div>
        <Chart :points="points" :active="state.running"/>
        <div class="sums">本次会话 <span>下载 <b>{{size(state.metrics?.down||0)}}</b></span><span>上传 <b>{{size(state.metrics?.up||0)}}</b></span></div>
      </div>
      <button class="footlink" @click="page=active?.count?1:2"><CircleHelp/>{{active?.count?'查看当前策略组和代理节点':'当前为直连配置。导入配置后可使用远程代理节点。'}}<ArrowRight/></button>
    </section>
    <section v-else-if="page===1" class="stack node-page">
      <div class="card blank" v-if="!state.running"><Server/><h3>等待核心启动</h3><p>启动后可查看当前策略组和节点。</p><button class="primary" @click="page=0">返回概览</button></div>
      <NodePanel v-else :groups="groups" :session="state.session||''" :mode="state.mode" :busy="!!busy"
        :builtin="state.active===1" :subscription="!!active?.subscription" :node-dns="!!state.nodeDns"
        :unified-delay="!!state.unifiedDelay" :concurrent="!!state.concurrent" @select="chooseNode" @profiles="page=2" @refresh="updateGroups"/>
    </section>
    <section v-else-if="page===2" class="stack profiles-page">
      <template v-for="(p,i) in orderedProfiles" :key="p.id">
        <h3 v-if="i===0" class="section-title"><Radio/>当前配置</h3>
        <h3 v-if="i===1" class="section-title"><Layers3/>其他配置 <small>{{orderedProfiles.length-1}}</small></h3>
        <article class="card profile" :class="{current:p.id===state.active}">
          <span :class="['profile-icon',p.subscription?'remote':p.id===1?'built-in':'local']"><Globe2 v-if="p.subscription"/><ShieldCheck v-else-if="p.id===1"/><FileText v-else/></span>
          <div class="grow">
            <div class="profile-head"><h3 :title="p.name">{{p.name}}</h3><span class="active-badge" v-if="p.id===state.active"><CircleCheck/>已选用</span></div>
            <p class="profile-meta"><span>{{p.id===1?'内置直连':p.subscription?'HTTPS 订阅':'本地 YAML'}}</span><span v-if="p.id!==1">{{p.count}} 个节点</span><span v-if="p.id!==1"><Clock3/>{{stamp(p.updated,true)}}</span></p>
          </div>
          <div class="profile-actions">
            <button v-if="p.id!==1" :disabled="!!busy" @click="editProfile(p)"><PencilLine/>编辑</button>
            <button :disabled="!!busy||!native" @click="exportProfile(p)" title="导出 YAML"><Download/>导出</button>
            <button v-if="p.id!==1" :disabled="!!busy" @click="duplicateProfile(p)" title="复制为新配置"><Copy/>复制</button>
            <button v-if="p.subscription" :disabled="!!busy||p.id===state.active&&state.running" :title="p.id===state.active&&state.running?'停止核心后可更新当前订阅':'从原地址更新订阅'" @click="run('refresh',{id:p.id},'已更新订阅')"><RefreshCw/>更新</button>
            <button v-if="p.id!==state.active" class="use-profile" :disabled="!!busy||state.running" :title="state.running?'停止核心后可切换':'切换到此配置'" @click="run('activate',{id:p.id},'当前配置已更换')"><Check/>使用</button>
            <button v-if="p.id!==1&&p.id!==state.active" aria-label="删除配置" :disabled="!!busy" class="plain remove-profile" @click="removeId=p.id;modal='delete'"><Trash2/></button>
          </div>
        </article>
      </template>
      <div class="profile-tip"><CircleHelp/>{{state.running?'运行中可以直接改名。更新当前订阅或切换配置前，请先在概览停止核心。':'支持 HTTPS 订阅和本地 YAML。点击「使用」切换配置。'}}</div>
    </section>
    <section v-else-if="page===3" class="stack">
      <label class="search"><Search/><input v-model="filter" placeholder="搜索规则或策略名称"/></label>
      <div class="card tablebox"><table><thead><tr><th>顺序</th><th>匹配条件</th><th>策略</th></tr></thead>
        <tbody><template v-for="(r,i) in rules" :key="i"><tr v-if="search(r)"><td>{{i+1}}</td><td>{{r.replace(/,no-resolve$/i,'').split(',').slice(0,-1).join(', ')}}</td><td>{{r.replace(/,no-resolve$/i,'').split(',').at(-1)}}</td></tr></template></tbody>
      </table><div v-if="!rules.some(search)" class="blank">没有匹配的规则</div></div>
    </section>
    <section v-else-if="page===4" class="stack">
      <div class="connection-tools">
        <label class="search"><Search/><input v-model="filter" placeholder="搜索目标、规则或节点"/><button v-if="filter" class="clear-search" aria-label="清空搜索" @click="filter=''"><X/></button></label>
        <div class="seg connection-filter" role="group" aria-label="连接协议筛选">
          <button :class="{sel:networkFilter==='all'}" @click="networkFilter='all'"><Filter/>全部</button>
          <button :class="{sel:networkFilter==='tcp'}" @click="networkFilter='tcp'">TCP</button>
          <button :class="{sel:networkFilter==='udp'}" @click="networkFilter='udp'">UDP</button>
        </div>
        <button class="plain danger-action" :disabled="!!busy||!native||!state.running||!state.metrics?.count" @click="closeAllConnections"><XCircle/>关闭全部</button>
      </div>
      <div class="card tablebox"><table><thead><tr><th>目标</th><th>协议</th><th>策略 / 规则</th><th>下载</th><th>上传</th></tr></thead>
        <tbody><tr v-for="(x,i) in rows" :key="i"><td>{{x.host}}:{{x.port}}</td><td>{{x.network}}</td><td>{{x.via}} · {{x.rule}}</td><td>{{size(x.down)}}</td><td>{{size(x.up)}}</td></tr></tbody></table>
        <div class="blank" v-if="!rows.length"><Cable/><h3>{{state.running?'暂无匹配的连接':'代理核心未启动'}}</h3><p>活动连接会在这里自动更新。</p></div>
      </div>
    </section>
    <section v-else-if="page===5" class="card tablebox">
      <div v-for="(l,i) in state.logs" :key="i" class="log"><time>{{stamp(l.time)}}</time><span class="dot green"></span>{{l.message}}</div>
      <div class="blank" v-if="!state.logs.length">暂无客户端事件</div>
    </section>
    <section v-else class="stack preferences">
      <h3 class="section-title">启动与关闭</h3>
      <div class="card settings">
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon blue"><Power/></span><div><h3>登录 Windows 时启动</h3>
            <p>{{state.autostart===null?'无法读取当前账户的启动项，请检查 Windows 权限。':state.temporary?'登录后在托盘启动。临时会话无法保存上次的运行状态。':'登录后在托盘启动，按上次状态恢复核心、系统代理或 TUN。TUN 可能需要管理员授权。'}}</p>
          </div></div>
          <button role="switch" aria-label="登录 Windows 时启动" :aria-checked="!!state.autostart" :class="['switch',{enabled:state.autostart}]" @click="toggleAutostart" :disabled="!!busy||!native||!loaded||state.autostart===null"><i></i></button>
        </div>
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon purple"><PanelLeftClose/></span><div><h3>关闭主窗口时</h3>
            <p>{{state.closeAction==='exit'?'停止核心、释放 TUN 并尝试恢复原系统代理。':'保持后台运行，点击托盘图标可重新打开。'}}</p>
          </div></div>
          <div class="seg close-choice" role="group" aria-label="关闭主窗口时">
            <button :class="{sel:state.closeAction==='tray'}" :aria-pressed="state.closeAction==='tray'" :disabled="!!busy||!native||!loaded" @click="setCloseAction('tray')"><PanelLeftClose/>收至托盘</button>
            <button :class="{sel:state.closeAction==='exit'}" :aria-pressed="state.closeAction==='exit'" :disabled="!!busy||!native||!loaded" @click="setCloseAction('exit')"><PowerOff/>停止并退出</button>
          </div>
        </div>
      </div>
      <h3 class="section-title">网络与代理</h3>
      <div class="card settings">
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon mint"><Shield/></span><div><h3>TUN 模式</h3><p>{{tunHint}}</p></div></div>
          <button role="switch" aria-label="TUN 模式" :aria-checked="state.tun" :class="['switch',{enabled:state.tun}]" @click="toggleTun" :disabled="!allowTun"><i></i></button>
        </div>
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon blue"><EthernetPort/></span><div><h3>本地混合端口</h3><p>HTTP 和 SOCKS5 共用{{state.running?'，停止核心后可修改。':'，仅限本机访问。'}}</p></div></div>
          <form class="port" @submit.prevent="run('port',{port},'已保存端口')"><input aria-label="本地混合端口" type="number" min="1024" max="65535" required v-model.number="port" :disabled="state.running"/><button class="primary" :disabled="!!busy||state.running||!native||port===state.port">保存</button></form>
        </div>
      </div>
      <h3 class="section-title">软件更新</h3>
      <div class="card settings">
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon blue"><Download/></span>
            <div><h3>Light Rocket <span v-if="state.appVersion">v{{state.appVersion}}</span></h3>
              <p role="status">{{summary}}</p>
              <p v-if="checkError" class="field-error" role="alert">{{checkError}}</p>
            </div>
          </div>
          <div class="update-actions">
            <button :disabled="!native||!loaded||checking||!!busy" @click="checkUpdate()"><RefreshCw :class="{spin:checking}"/>{{checking?'检查中…':'检查更新'}}</button>
            <button v-if="available" class="primary" :disabled="checking||!!busy" @click="showUpdate">查看更新</button>
          </div>
        </div>
        <div class="pair">
          <div class="setting-leading"><span class="setting-icon mint"><Clock3/></span>
            <div><h3>自动检查更新</h3><p>启动 10 秒后检查，此后每 24 小时检查一次。确认后才会下载。</p></div>
          </div>
          <button role="switch" aria-label="自动检查更新" :aria-checked="automatic" :class="['switch',{enabled:automatic}]" :disabled="!native||!!busy" @click="toggleUpdates"><i></i></button>
        </div>
      </div>
      <h3 class="section-title">隐私与安全</h3>
      <div class="card settings">
        <div class="pair"><div class="setting-leading"><span class="setting-icon gray"><LockKeyhole/></span><div><h3>本机访问</h3><p>控制接口使用随机端口和密钥，禁止局域网连接。</p></div></div><span class="tag">127.0.0.1</span></div>
        <div class="pair"><div class="setting-leading"><span class="setting-icon gray"><Database/></span><div><h3>配置存储</h3><p>{{state.temporary?'仅保存在内存中，退出时丢弃。':'配置内容和订阅地址由当前 Windows 账户加密保护。'}}</p></div></div><span class="tag">{{state.temporary?'临时会话':'SQLite · DPAPI'}}</span></div>
      </div>
    </section>
  </main>
  <div v-if="message" class="toast" role="status"><CheckCircle2/>{{message}}</div>
  <div v-if="modal" class="back" @click.self="!busy&&close()">
    <div class="dialog" tabindex="-1" role="dialog" aria-modal="true" aria-labelledby="dialog-title">
      <div class="pair"><h2 id="dialog-title">{{modal==='update'?'发现新版本 v'+available?.version:modal==='add'?'导入配置':modal==='edit'?(editing?.subscription?'编辑订阅':'编辑本地配置'):modal==='tun'?'开启 TUN 模式？':modal==='system'?'开启系统代理？':'删除此配置？'}}</h2><button :disabled="!!busy" class="plain" aria-label="关闭" @click="close"><X/></button></div>
      <template v-if="modal==='update'&&available">
        <div class="edit-link">
          <span><Download/>Light Rocket · 当前版本 v{{state.appVersion}}</span>
          <p class="release-notes">{{available.notes?.trim()||'此版本未提供更新说明。'}}</p>
        </div>
        <p v-if="state.temporary" class="field-error">当前是临时会话，更新重启后将丢失临时配置和选择。请先导出需要保留的配置。</p>
        <p v-else>验证签名后将安装并重启。现有连接会短暂中断，重启后会尝试恢复代理状态。{{state.tun?'恢复 TUN 可能需要管理员授权。':''}}</p>
        <div v-if="progress" class="update-progress" role="status">
          <progress :value="progress.stage==='download'&&progress.total?progress.received/progress.total:undefined" aria-label="软件更新进度"/>
          <p>{{progressText}}</p>
        </div>
        <div v-else class="buttons">
          <button class="plain" @click="skipUpdate">跳过此版本</button>
          <button @click="close">稍后提醒</button>
          <button class="primary" @click="installUpdate"><Download/>立即更新</button>
        </div>
      </template>
      <form v-else-if="modal==='edit'" @submit.prevent="saveEdit" class="stack edit-profile">
        <label class="edit-name">配置名称<input ref="editNameInput" aria-label="配置名称" v-model="form.name" @input="fail=''" :disabled="!!busy" maxlength="60" required autocomplete="off" /></label>
        <div v-if="editing?.subscription" class="edit-link">
          <div class="pair"><span><Link2/>订阅地址</span>
            <button type="button" class="plain" :disabled="!!busy||editingActive" @click="replaceUrl=!replaceUrl;form.url='';fail=''">{{replaceUrl?'保留原地址':'更换地址'}}</button>
          </div>
          <template v-if="replaceUrl">
            <input aria-label="新订阅地址" v-model.trim="form.url" @input="fail=''" :disabled="!!busy" type="password" autocomplete="new-password" placeholder="粘贴新的 HTTPS 订阅地址" required/>
            <p>下载并校验通过后生效。失败时原名称、地址和节点均保留。</p>
          </template>
          <p v-else>{{editingActive?'当前订阅正在运行，可以直接改名。更换地址前请先停止核心。':'原地址已隐藏。只改名称时无需重新输入地址。'}}</p>
        </div>
        <p v-else>修改名称会保留已导入的节点和规则。</p>
        <span v-if="editProblem" class="field-error" role="alert">{{editProblem}}</span>
        <div class="buttons"><button type="button" :disabled="!!busy" @click="close">取消</button><button class="primary" :disabled="!!busy||!!editProblem||(!replaceUrl&&editedName===editing?.name)"><LoaderCircle v-if="busy" class="spin"/>{{busy?(replaceUrl?'下载并校验中…':'保存中…'):replaceUrl?'校验并保存':'保存修改'}}</button></div>
      </form>
      <form v-else-if="modal==='add'" @submit.prevent="save" class="stack">
        <div class="seg"><button type="button" :disabled="!!busy||reading" :class="{sel:source==='url'}" @click="source='url';fail=''">HTTPS 订阅</button><button type="button" :disabled="!!busy||reading" :class="{sel:source==='file'}" @click="source='file';fail=''">本地 YAML</button></div>
        <template v-if="source==='file'">
          <label class="file"><Upload/>选择 YAML 文件<input hidden type="file" :disabled="!!busy||reading" accept=".yml,.yaml,.txt,.json" @change="fileChanged"/></label>
          <textarea required :disabled="!!busy||reading" v-model="form.yaml" placeholder="或在此粘贴完整的 YAML 内容" rows="5" spellcheck="false"/>
        </template>
        <label v-else>订阅地址<input type="password" :disabled="!!busy" autocomplete="off" required v-model.trim="form.url" placeholder="粘贴 Clash 或 Clash Meta 的 HTTPS 地址"/></label>
        <label>配置名称（可选）<input :disabled="!!busy" v-model.trim="form.name" maxlength="60" :placeholder="suggestedName" /></label>
        <p>已内置 GEOIP 和 GEOSITE 数据。远程规则集会在启动后联网加载，请仅导入可信配置。导入不会自动切换。</p>
        <div class="buttons"><button type="button" :disabled="!!busy" @click="close">取消</button><button class="primary" :disabled="!!busy||reading"><LoaderCircle v-if="busy||reading" class="spin"/>{{reading?'读取中…':busy?(source==='url'?'下载并校验中…':'校验中…'):'校验并保存'}}</button></div>
      </form>
      <template v-else-if="modal==='tun'">
        <p>Light Rocket 会请求 Windows 管理员权限，重启核心并创建虚拟网卡。现有连接会中断，其他应用的流量也可能经过当前配置。</p>
        <div class="edit-link tun-info"><span><Shield/>{{modes[state.mode]}}模式 · {{active?.name}}</span>
          <p>请先关闭其他 VPN 或 TUN。保留系统 DNS，部分查询可能直连。停止核心后自动关闭 TUN。</p>
          <p v-if="state.autostart&&!state.temporary">已开启登录自启。如果退出前 TUN 仍在运行，下次登录时会尝试恢复，Windows 可能再次请求管理员授权。</p>
          <p v-if="state.mode==='direct'||state.active===1" class="field-error">当前使用直连，开启 TUN 后仍会直连。</p>
        </div>
        <div class="buttons"><button :disabled="!!busy" @click="close">取消</button>
          <button class="primary" :disabled="!!busy||!allowTun" @click="run('tun',{on:true},'TUN 已开启')"><LoaderCircle v-if="busy" class="spin"/><Shield v-else/>{{busy?'正在切换…':'开启 TUN'}}</button></div>
      </template>
      <template v-else>
        <p v-if="modal==='system'">遵循 Windows 系统代理的应用将通过 127.0.0.1:{{state.port}} 连接。停止核心或退出时，Light Rocket 会尝试恢复原有代理设置。</p>
        <p v-else>将同时删除本机保存的节点信息与订阅地址，此操作无法撤销。</p>
        <div class="buttons"><button :disabled="!!busy" @click="close">取消</button><button :disabled="!!busy" :class="modal==='system'?'primary':'danger'" @click="modal==='system'?run('system',{on:true}):run('delete',{id:removeId})">{{modal==='system'?'开启系统代理':'确认删除'}}</button></div>
      </template>
      <div v-if="fail" class="warning" role="alert"><AlertCircle/>{{fail}}</div>
    </div>
  </div>
</div>
</template>
