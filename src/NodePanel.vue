<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { Check, CircleStop, Gauge, LoaderCircle, Search, Settings2, Signal, Timer, X, ChevronRight, ChevronsDownUp, ChevronsUpDown, Layers3, Globe2, MousePointer2, Zap, Shuffle, ShieldCheck } from 'lucide-vue-next'
import { call, type Group, type Mode, type ProxyNode } from './api'
import { results, targets, target, timeout, expandedGroups, type Result } from './latency'

const props=defineProps<{groups:Group[];session:string;mode:Mode;busy:boolean;builtin:boolean;subscription:boolean;nodeDns:boolean;unifiedDelay:boolean;concurrent:boolean}>()
const emit=defineEmits<{select:[group:string,node:string];refresh:[];profiles:[]}>()
type Phase = 'queued'|'checking'|'idle'|Result['status']
const key=(n:ProxyNode)=>JSON.stringify([n.provider,n.name])
const pending=reactive(new Map<string,'checking'|'queued'>())
const filter=ref(''), sort=ref('default'), hideFailed=ref(false), settings=ref(false)
const progress=ref({total:0,done:0,ok:0,stopped:false})
const problem=ref(''), testing=ref(false)
let generation=0, interval:number
function read(n:ProxyNode):{status:Phase;delay?:number;time?:number;target?:string}{
  const k=key(n),phase=pending.get(k)
  if(phase)return {status:phase}
  const recent=results.get(k)
  const time=n.measured?Date.parse(n.measured):0
  if(recent&&(!time||recent.time>=time))return recent
  if(n.delay==null)return {status:'idle'}
  return {status:n.delay>0?'ok':'failed',delay:n.delay,time}
}
function label(n:ProxyNode){
  const r=read(n)
  return r.status==='ok'?r.delay+' ms':({queued:'排队中',checking:'测试中',idle:'未测',timeout:'超时',failed:'失败',missing:'未找到'})[r.status]
}
function tone(n:ProxyNode){
  const r=read(n)
  if(r.status==='ok')return r.delay!<150?'fast':r.delay!<350?'medium':'slow'
  return r.status
}
function description(n:ProxyNode){
  const r=read(n)
  const source=r.target||'核心记录'
  const when=r.time?new Date(r.time).toLocaleTimeString('zh-CN',{hour12:false}):''
  return (when?source+' · '+when+' · ':'')+'点击测试延迟'
}
function rank(n:ProxyNode){
  const r=read(n)
  if(!n.testable)return -1
  return r.status==='ok'?r.delay!:['failed','timeout','missing'].includes(r.status)?100001:100000
}
const unique=(nodes:ProxyNode[])=>Array.from(new Map(nodes.filter(n=>n.testable).map(n=>[key(n),n])).values())
const modeGroups=computed(()=>{
  const configured=props.groups.filter(g=>g.name!=='GLOBAL')
  const global=props.groups.find(g=>g.name==='GLOBAL')
  if(props.mode==='global')return global?[global]:configured
  return configured
})
const groupTypes:Record<string,string>={Selector:'手动',URLTest:'自动测速',Fallback:'故障转移',LoadBalance:'负载均衡',Relay:'链式代理'}
function groupIcon(g:Group){
  if(g.name==='GLOBAL')return Globe2
  return g.kind==='Selector'?MousePointer2:g.kind==='URLTest'?Zap:g.kind==='Fallback'?ShieldCheck:Shuffle
}
const searchExpanded=reactive(new Map<string,boolean>())
const searching=computed(()=>!!filter.value.trim())
watch(filter,()=>searchExpanded.clear())
function isOpen(name:string){
  if(searching.value)return searchExpanded.get(name)??true
  return expandedGroups.get(name)??(modeGroups.value[0]?.name===name)
}
function setOpen(name:string,open:boolean){
  const map=searching.value?searchExpanded:expandedGroups
  map.set(name,open)
}
const all=computed(()=>unique(modeGroups.value.flatMap(g=>g.nodes)))
const matchingGroups=computed(()=>{
  const search=filter.value.trim().toLowerCase()
  return modeGroups.value.map(g=>{
    const nodes=g.nodes.filter(n=>(g.name+' '+n.name).toLowerCase().includes(search))
    return {...g,nodes,targets:unique(nodes),current:g.nodes.find(n=>n.name===g.now)}
  })
})
const visible=computed(()=>matchingGroups.value.map(g=>{
  const nodes=g.nodes.filter(n=>!hideFailed.value||!n.testable||!['failed','timeout','missing'].includes(read(n).status))
  if(sort.value==='latency'&&!testing.value)nodes.sort((a,b)=>rank(a)-rank(b))
  return {...g,nodes}
}).filter(g=>g.nodes.length))
const selected=computed(()=>filter.value.trim()?unique(matchingGroups.value.flatMap(g=>g.targets)):all.value)
const anyOpen=computed(()=>visible.value.some(g=>isOpen(g.name)))
function toggleAll(){
  const open=!anyOpen.value
  for(const g of visible.value)setOpen(g.name,open)
}
function stop(){
  generation++
  if(testing.value)progress.value.stopped=true
  testing.value=false
  pending.clear()
}
async function test(nodes:ProxyNode[]){
  if(testing.value||props.busy||!nodes.length)return
  const run=++generation, session=props.session
  const batch=unique(nodes)
  if(!batch.length)return
  const options={session,target:target.value,timeout:timeout.value}
  problem.value=''
  progress.value={total:batch.length,done:0,ok:0,stopped:false}
  testing.value=true
  for(const node of batch)pending.set(key(node),'queued')
  let next=0
  async function worker(){
    while(run===generation&&next<batch.length){
      const n=batch[next++], k=key(n)
      pending.set(k,'checking')
      try{
        const result=await call<Result>('delay',{...options,name:n.name,provider:n.provider})
        if(run!==generation||props.session!==session)return
        pending.delete(k)
        results.set(k,{...result,time:Date.now(),target:targets[options.target]})
        progress.value.done++
        if(result.status==='ok')progress.value.ok++
      }catch(e){
        if(run===generation){stop();problem.value=String(e)}
        return
      }
    }
  }
  await Promise.all(Array.from({length:Math.min(batch.length,6)},worker))
  if(run===generation){
    testing.value=false
    if(batch.length>1&&!progress.value.ok)
      problem.value=props.subscription&&!props.nodeDns
        ?'本次测试均未通过。当前使用系统 DNS。旧版导入的订阅请先停止核心，再到概览点「更新订阅并启动」。也可更换测速目标或延长超时时间。'
        :'本次测试均未通过。请在测速设置中更换测试目标或将超时改为 10 秒，再单测一个节点。'
  }
}
watch(()=>props.session,()=>{stop();progress.value.total=0;problem.value='';filter.value='';hideFailed.value=false})
watch(()=>props.mode,()=>{stop();progress.value.total=0;problem.value='';filter.value=''})
onMounted(()=>{interval=window.setInterval(()=>{
  if(!document.hidden&&!testing.value&&!props.busy)emit('refresh')
},15000)})
onBeforeUnmount(()=>{stop();window.clearInterval(interval)})
</script>

<template>
  <div v-if="builtin" class="hint pair">
    <span>当前使用内置直连。请先停止核心，选用订阅并启动核心后再测节点。</span>
    <button @click="emit('profiles')">配置管理</button>
  </div>
  <div v-else-if="mode==='direct'" class="hint">当前为直连模式。测速可以单独检查节点，日常流量仍会直连。可在概览切换到规则或全局模式。</div>
  <section class="card latency-tools" v-if="all.length">
    <div class="tool-line">
      <label class="search"><Search/><input aria-label="搜索组名或节点" v-model="filter" placeholder="搜索组名或节点"/><button v-if="filter" class="clear-search" aria-label="清空搜索" @click="filter=''"><X/></button></label>
      <div class="seg">
        <button :class="{sel:sort==='default'}" @click="sort='default'">默认顺序</button>
        <button :class="{sel:sort==='latency'}" @click="sort='latency'">延迟优先</button>
      </div>
      <button class="plain" aria-label="测速设置" title="测速设置" :aria-expanded="settings" @click="settings=!settings"><Settings2/></button>
      <button v-if="testing" class="stop batch" @click="stop"><CircleStop/>停止测速</button>
      <button v-else class="primary batch" :disabled="busy||!selected.length" @click="test(selected)"><Gauge/>{{filter.trim()?'测匹配项':'全部测速'}} · {{selected.length}}</button>
    </div>
    <div class="test-options" v-if="settings">
      <label>测试目标 <select v-model="target" :disabled="testing"><option v-for="(host,id) in targets" :key="id" :value="id">{{host}}</option></select></label>
      <label>超时时间 <select v-model="timeout" :disabled="testing"><option v-for="ms in [3000,5000,10000]" :key="ms" :value="ms">{{ms/1000}} 秒</option></select></label>
      <span v-if="target==='cloudflareHttp'">HTTP 仅用于对照测试，结果可能受中间网络影响。</span>
      <span v-if="unifiedDelay">统一延迟优先显示连接建立后第二次请求的耗时。</span>
    </div>
    <div class="pair tool-caption">
      <span v-if="progress.total" role="status">{{testing?'测试中':progress.stopped?'已停止':'已完成'}} {{progress.done}} / {{progress.total}} · 成功 {{progress.ok}} · 未通过 {{progress.done-progress.ok}}</span>
      <span v-else>点右侧延迟单测，点节点名称切换</span>
      <label><input type="checkbox" v-model="hideFailed"/>隐藏失败和超时</label>
    </div>
    <div class="progress-track" v-if="testing"><i :style="{width:(100*progress.done/progress.total)+'%'}"/></div>
    <p class="test-target"><Timer/>{{targets[target]}} · {{timeout/1000}} 秒超时 · {{nodeDns?'订阅节点 DNS':'系统 DNS'}}{{concurrent?' · 并发连接':''}}{{unifiedDelay?' · 统一延迟':''}}</p>
  </section>
  <div v-if="problem" class="warning" role="alert">{{problem}}<button class="plain" aria-label="关闭错误" @click="problem=''"><X/></button></div>
  <div class="pair group-bar" v-if="visible.length">
    <h3><Layers3/>策略组 <span>{{visible.length}}</span></h3>
    <button class="plain" @click="toggleAll"><ChevronsDownUp v-if="anyOpen"/><ChevronsUpDown v-else/>{{anyOpen?'全部折叠':'全部展开'}}</button>
  </div>
  <div v-for="(g,index) in visible" :key="g.name" class="card group" :class="{expanded:isOpen(g.name)}">
    <div class="pair group-title">
      <h3>
        <button class="group-toggle" :aria-expanded="isOpen(g.name)" :aria-controls="'group-'+index"
          :aria-label="(isOpen(g.name)?'折叠 ':'展开 ')+g.name" @click="setOpen(g.name,!isOpen(g.name))">
          <ChevronRight class="fold-arrow"/>
          <span :class="['group-symbol',g.name==='GLOBAL'?'world':g.kind]"><component :is="groupIcon(g)"/></span>
          <span class="group-summary">
            <span class="group-name"><strong :title="g.name">{{g.name==='GLOBAL'?'GLOBAL · 全局出口':g.name}}</strong><span class="kind-tag" :title="g.kind">{{groupTypes[g.kind]||g.kind}} · {{g.nodes.length}} 项</span></span>
            <span v-if="g.now" class="chosen-text" :title="g.now"><span>{{g.kind==='Selector'?'已选':'当前'}}</span><b>{{g.now}}</b><em v-if="g.current?.testable&&read(g.current).status!=='idle'" :class="tone(g.current)">{{label(g.current)}}</em></span>
          </span>
        </button>
      </h3>
      <button v-if="g.targets.length" :disabled="testing||busy" class="group-test" @click="test(g.targets)"><Signal/>{{filter.trim()?'测匹配项':'本组测速'}} · {{g.targets.length}}</button>
    </div>
    <div :id="'group-'+index" v-show="isOpen(g.name)" class="nodes">
      <div v-for="n in (isOpen(g.name)?g.nodes:[])" :key="key(n)" class="node" :class="{selected:g.now===n.name}">
        <button class="choose-node" :aria-pressed="g.now===n.name" :disabled="busy||g.kind!=='Selector'" @click="emit('select',g.name,n.name)" :title="n.name">
          <strong>{{n.name}}</strong><small><Check v-if="g.now===n.name"/>{{groupTypes[n.kind]||n.kind}}</small>
        </button>
        <button v-if="n.testable" :class="['delay',tone(n)]" :disabled="busy||testing" :title="description(n)" :aria-label="'测试延迟 '+n.name+' '+label(n)" @click="test([n])">
          <LoaderCircle v-if="tone(n)==='checking'" class="spin"/><Gauge v-else-if="tone(n)==='idle'"/>{{label(n)}}
        </button>
      </div>
    </div>
  </div>
  <div class="card blank" v-if="!visible.length&&!builtin">{{modeGroups.length?'没有匹配的节点，请检查搜索或筛选条件':groups.length?'当前配置没有订阅策略组。全局出口仅在全局模式显示。':'正在读取策略组…'}}</div>
</template>
