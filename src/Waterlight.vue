<script setup lang="ts">
defineProps<{ paused: boolean }>()
</script>

<template>
  <svg class="wallpaper" :class="{paused}" aria-hidden="true" viewBox="0 0 1200 800" preserveAspectRatio="none" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <linearGradient id="sky" x2=".87" y2="1">
        <stop stop-color="#accfff"/><stop offset=".32" stop-color="#e1f3ff"/>
        <stop offset=".63" stop-color="#c4e4ff"/><stop offset="1" stop-color="#beaeff"/>
      </linearGradient>
      <linearGradient id="indigo" x1=".18" y1="1" x2=".79" y2=".02">
        <stop stop-color="#2fe2f5" stop-opacity=".05"/><stop offset=".57" stop-color="#8889ff" stop-opacity=".55"/>
        <stop offset=".92" stop-color="#f4d4ff" stop-opacity=".85"/><stop offset="1" stop-color="#fffbff"/>
      </linearGradient>
      <linearGradient id="sea" x1=".45" y1="1" x2=".12" y2=".03">
        <stop stop-color="#5aabfc"/><stop offset=".32" stop-color="#57d0ff"/>
        <stop offset=".76" stop-color="#a8fff6"/><stop offset="1" stop-color="#f7fffc"/>
      </linearGradient>
      <linearGradient id="shore" x1=".72" y1="0" x2=".4" y2="1">
        <stop stop-color="#f1ffff"/><stop offset=".23" stop-color="#bfddff"/>
        <stop offset=".63" stop-color="#7bb4f6"/><stop offset="1" stop-color="#5197eb"/>
      </linearGradient>
      <linearGradient id="foam" x1=".1" y1=".1" x2=".9" y2="1">
        <stop stop-color="#d9ffff" stop-opacity=".12"/><stop offset=".6" stop-color="#fbffff" stop-opacity=".55"/>
        <stop offset="1" stop-color="#c3f2ff" stop-opacity=".14"/>
      </linearGradient>
      <radialGradient id="pearl" cx=".49" cy=".45" r=".56">
        <stop stop-color="#ffffff" stop-opacity="0"/><stop offset=".83" stop-color="#f4ffff" stop-opacity=".12"/>
        <stop offset=".96" stop-color="#fff" stop-opacity=".34"/><stop offset="1" stop-color="#f0faff" stop-opacity=".03"/>
      </radialGradient>
      <linearGradient id="silk" x1=".12" y1=".75" x2="1" y2=".12">
        <stop stop-color="#c3fff9" stop-opacity="0"/><stop offset=".42" stop-color="#ddfaff" stop-opacity=".53"/>
        <stop offset=".83" stop-color="#ffffff" stop-opacity=".82"/><stop offset="1" stop-color="#ffffff" stop-opacity="0"/>
      </linearGradient>
      <linearGradient id="crest" x1="0" x2="1" y2=".1">
        <stop stop-color="#fcffff" stop-opacity=".05"/><stop offset=".27" stop-color="#ffffff" stop-opacity=".84"/>
        <stop offset=".59" stop-color="#dffbff" stop-opacity=".28"/><stop offset=".85" stop-color="#fff" stop-opacity=".74"/>
        <stop offset="1" stop-color="#fff" stop-opacity="0"/>
      </linearGradient>
    </defs>
    <path fill="url(#sky)" d="M0 0H1200V800H0Z"/>
    <!-- Extend every closed edge past the viewBox, including at maximum tilt. -->
    <g class="ribbon iris"><g>
      <path fill="url(#indigo)" d="M224 1000C1120 684 572 -54 1420 -162V1000Z"/>
      <path fill="url(#silk)" d="M604 773C966 479 796 -8 1370 -111C843 1 1038 505 604 773Z"/>
    </g></g>
    <g class="ribbon lilac"><g>
      <path fill="url(#indigo)" d="M140 982C1190 775 599 44 1440 -96V1000Z"/>
      <path fill="url(#silk)" d="M703 633C995 315 814 22 1400 -72C879 31 1078 302 703 633Z"/>
      <ellipse fill="url(#pearl)" cx="1088" cy="-50" rx="234" ry="151" transform="rotate(-32 1088 -50)"/>
    </g></g>
    <g class="ribbon blue"><g>
      <path fill="url(#shore)" d="M-200 -155C418 -10 111 582 717 663S1070 516 1400 371V1030H-200Z"/>
      <path fill="url(#crest)" d="M-200 -155C418 -10 111 582 717 663C94 596 425 2 -200 -155Z"/>
    </g></g>
    <g class="ribbon tide"><g>
      <path fill="url(#sea)" d="M-200 13C233 119 -24 647 550 716S1119 520 1400 267V1020H-200Z"/>
      <path fill="url(#crest)" d="M-200 13C233 119 -24 647 550 716S1119 520 1400 267C1135 580 1027 804 550 727S219 127 -200 13Z"/>
    </g></g>
    <g class="ribbon surf"><g>
      <path fill="url(#foam)" d="M-200 96C192 140 -39 624 461 723S1119 570 1400 274C1133 622 949 885 416 773S94 286 -200 234Z"/>
      <path fill="none" stroke="url(#crest)" stroke-width="2" d="M-200 96C192 140 -39 624 461 723S1119 570 1400 274"/>
    </g></g>
  </svg>
</template>

<style scoped>
/* Offset the two motions by a quarter cycle so the folds move through each turn. */
.ribbon,.ribbon>g{
  transform-origin:600px 400px;
  animation:drift 9s ease-in-out var(--phase) infinite alternate;
}
.ribbon>g{animation-name:rise;animation-delay:calc(var(--phase) - 4.5s)}
.iris{--phase:-2.7s;--x:76px;--y:38px;--tilt:-7deg;--roll:2deg}
.lilac{--phase:-5.1s;--x:87px;--y:50px;--tilt:6deg;--roll:-3deg}
.blue{--phase:-11.2s;--x:68px;--y:55px;--tilt:5deg;--roll:-4deg}
.tide{--phase:-8.1s;--x:55px;--y:42px;--tilt:-6deg;--roll:3deg}
.surf{--phase:-6s;--x:46px;--y:48px;--tilt:4deg;--roll:4deg}
.paused .ribbon,.paused .ribbon>g{animation-play-state:paused}
@keyframes drift{
  from{transform:translateX(calc(-1 * var(--x))) skewX(calc(-1 * var(--tilt)))}
  to{transform:translateX(var(--x)) skewX(var(--tilt))}
}
@keyframes rise{
  from{transform:translateY(calc(-1 * var(--y))) skewY(calc(-1 * var(--roll)))}
  to{transform:translateY(var(--y)) skewY(var(--roll))}
}
</style>
