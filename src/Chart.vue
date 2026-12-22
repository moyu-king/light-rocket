<script setup lang="ts">
import {computed} from 'vue'
import {size} from './api'
const props=defineProps<{points:number[][];active:boolean}>()
const high=computed(()=>Math.max(1024,...props.points.flat()))
const path=(idx:number)=>props.points.map((p,i)=>
  (i===0?'M':'L')+((60-props.points.length+i)*720/59).toFixed(2)+' '+(128-122*p[idx]/high.value).toFixed(2)).join(' ')
</script>
<template>
 <div class="chart">
   <div class="axis"><span>{{size(high,0)}}</span><span>{{size(high/2,0)}}</span><span>0 B</span></div>
   <div class="plot">
    <svg viewBox="0 0 720 130" preserveAspectRatio="none" role="img" aria-label="最近一分钟网络速率曲线">
      <defs>
        <linearGradient id="wash" x1="0%" y1="0%" x2="0%" y2="100%">
          <stop offset="0%" stop-color="#008ce8" stop-opacity=".20" />
          <stop offset="100%" stop-color="#008ce8" stop-opacity=".01" />
        </linearGradient>
      </defs>
      <path v-for="i in [5,36,67,98,128]" :key="i" :d="'M0 '+i+' H720'" fill="none" stroke="#aac7e186" stroke-dasharray="4 4" />
      <template v-if="points.length>1">
        <path :d="path(0)+' L720 130 H'+(60-points.length)*720/59+' Z'" fill="url(#wash)" />
        <path v-for="i in [1,0]" :key="i" :d="path(i)" fill="none" :stroke="i?'#8861de':'#007ae0'" stroke-width="2.4" vector-effect="non-scaling-stroke" stroke-linejoin="round" />
      </template>
    </svg>
    <span v-if="!active||points.length<2" class="chart-note">{{active?'等待流量采样':'启动核心后显示实时速率'}}</span>
    <div class="ticks"><span>60 秒前</span><span>45 秒</span><span>30 秒</span><span>15 秒</span><span>现在</span></div>
   </div>
 </div>
</template>
