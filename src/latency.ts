import { reactive, ref } from 'vue'

export type Result = {status:'ok'|'timeout'|'failed'|'missing';delay?:number}
type Reading = Result & {time:number;target:string}

// Keep the latest result across page changes. Never persist node names to WebView storage.
export const results = reactive(new Map<string,Reading>())
// Same lifetime as results. Collapse preferences survive page navigation only.
export const expandedGroups = reactive(new Map<string,boolean>())
export const targets = {cloudflare:'cp.cloudflare.com · HTTPS',gstatic:'www.gstatic.com · HTTPS',cloudflareHttp:'cp.cloudflare.com · HTTP'}
export const target = ref<keyof typeof targets>('cloudflare')
export const timeout = ref(5000)
