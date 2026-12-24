import { invoke, isTauri } from '@tauri-apps/api/core'

export type Mode = 'rule' | 'global' | 'direct'
export type Profile = { id:number; name:string; count:number; updated:number; subscription:boolean }
export type ProxyNode = {name:string;kind:string;delay:number|null;measured:string|null;provider:string|null;testable:boolean}
export type Group = { name:string; now:string; kind:string; nodes:ProxyNode[] }
export type Row = { id?:string; host:string; port:string; network:string; rule:string; up:number; down:number; via:string }
export type State = {
  appVersion?:string
  nodeDns?:boolean; unifiedDelay?:boolean; concurrent?:boolean; tun:boolean; autostart:boolean|null; closeAction:'tray'|'exit'
  port:number; mode:Mode; active:number; running:boolean; version?:string; session?:string; temporary:boolean; hasCore:boolean; unreachable:boolean
  profiles:Profile[]; uptime:number; system:boolean; logs:{time:number;message:string}[]
  metrics: { up:number; down:number; count:number; rows:Row[] }|null
}
export const empty:State = { port:7890, mode:'rule', active:1, running:false, tun:false, autostart:false, closeAction:'tray', temporary:false, hasCore:false,
  profiles:[], unreachable:false, uptime:0, system:false, metrics:null,logs:[] }
export const native = isTauri()
export function call<T>(op:string,args:Record<string,unknown>={}):Promise<T>{
  return invoke<T>('dispatch',{op,args})
}
export function size(value:number, digits=1) {
  if (!Number.isFinite(value)||value<=0) return '0 B'
  const i=Math.min(4,Math.max(0,Math.floor(Math.log(value)/Math.log(1024))))
  return (value/1024**i).toFixed(i===0?0:digits)+' '+['B','KB','MB','GB','TB'][i]
}
export function duration(s:number) {
  return [Math.floor(s/3600),Math.floor(s%3600/60),s%60].map(v=>String(v).padStart(2,'0')).join(':')
}
export function stamp(s:number,date=false){
  const d=new Date(s*1000)
  return date?d.toLocaleDateString('zh-CN',{month:'short',day:'numeric',hour:'2-digit',minute:'2-digit'}): d.toLocaleTimeString('zh-CN',{hour12:false})
}
