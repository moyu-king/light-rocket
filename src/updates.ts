import { computed, onBeforeUnmount, onMounted, ref, watch, type Ref } from 'vue'
import { Channel, invoke } from '@tauri-apps/api/core'
import { native, size, stamp } from './api'

type Release = { version:string; notes:string|null }
type Progress = {stage:'download'; received:number; total:number|null} | {stage:'verify'|'install'}
const day = 24 * 60 * 60 * 1000

export function useUpdates(hidden:Ref<boolean>, loaded:Ref<boolean>, modal:Ref<string>,
  busy:Ref<string>, fail:Ref<string>, notify:(message:string)=>void) {
  const automatic=ref(true), skipped=ref(''), lastCheck=ref(0)
  const available=ref<Release|null>(null), checking=ref(false), checked=ref(false)
  const checkError=ref('')
  const pendingPrompt=ref(false), progress=ref<Progress>()
  let timer:number|undefined, disposed=false
  try {
    automatic.value=localStorage.getItem('updates.auto')!=='off'
    skipped.value=localStorage.getItem('updates.skip')||''
    lastCheck.value=Number(localStorage.getItem('updates.last'))||0
  } catch { /* Preferences can still be used for this session. */ }
  function save(key:string,value:string) {
    try { localStorage.setItem('updates.'+key,value) }
    catch { if(key!=='last')notify('更新偏好仅在本次运行中生效') }
  }
  const summary=computed(()=>{
    if(checking.value)return '正在检查更新…'
    const release=available.value
    const status=release?(release.version===skipped.value?'已跳过':'有新版本')+' v'+release.version
      :checked.value?'已是最新版本':''
    return [status,lastCheck.value?'上次检查 '+stamp(lastCheck.value,true):'尚未检查更新'].filter(Boolean).join(' · ')
  })
  const progressText=computed(()=>{
    const p=progress.value
    if(!p)return ''
    if(p.stage==='download')return '正在下载 '+size(p.received)+(p.total?' / '+size(p.total):'')
    return p.stage==='verify'?'正在验证安装包签名和版本…':'正在准备安装，即将重启…'
  })
  function schedule(delay:number) {
    clearTimeout(timer)
    if(native&&automatic.value&&!disposed)timer=window.setTimeout(()=>void checkUpdate(false),delay)
  }
  function toggleUpdates(){
    automatic.value=!automatic.value
    save('auto',automatic.value?'on':'off')
    pendingPrompt.value=false
    schedule(10000)
  }
  // Wait until the window is visible and other user actions have finished.
  watch([pendingPrompt,hidden,loaded,modal,busy],()=>{
    if(pendingPrompt.value&&!hidden.value&&loaded.value&&!modal.value&&!busy.value)showUpdate()
  })
  function showUpdate(){
    pendingPrompt.value=false
    if(!available.value||modal.value||busy.value)return
    fail.value=''
    modal.value='update'
  }
  async function checkUpdate(manual=true) {
    if(!native||disposed||checking.value)return
    if(busy.value==='update'||modal.value==='update'){schedule(day);return}
    checking.value=true
    if(manual){fail.value='';checkError.value=''}
    try {
      const release=await invoke<Release|null>('check_update')
      if(disposed)return
      checked.value=true
      checkError.value=''
      lastCheck.value=Math.floor(Date.now()/1000)
      save('last',String(lastCheck.value))
      available.value=release
      pendingPrompt.value=!!release&&(manual||(automatic.value&&release.version!==skipped.value))
      if(manual&&!release)notify('当前已是最新版本')
    } catch(e) {
      checked.value=false
      if(manual)checkError.value=String(e)
    } finally {
      checking.value=false
      schedule(day)
    }
  }
  function skipUpdate(){
    if(!available.value||busy.value)return
    skipped.value=available.value.version
    save('skip',skipped.value)
    modal.value=''
    fail.value=''
  }
  async function installUpdate(){
    if(!available.value||busy.value||checking.value)return
    busy.value='update'
    fail.value=''
    progress.value={stage:'download',received:0,total:null}
    const channel=new Channel<Progress>()
    channel.onmessage=value=>{progress.value=value}
    try {
      await invoke('install_update',{version:available.value.version,progress:channel})
    } catch(e) {
      fail.value=String(e)
    } finally {
      busy.value=''
      progress.value=undefined
    }
  }
  onMounted(()=>schedule(10000))
  onBeforeUnmount(()=>{disposed=true;clearTimeout(timer)})
  return {automatic,available,checking,checkError,summary,progress,progressText,toggleUpdates,checkUpdate,
    showUpdate,skipUpdate,installUpdate}
}
