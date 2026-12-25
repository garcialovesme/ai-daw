<script setup lang="ts">
/** 应用外壳：顶栏、传输条，下面是 [浏览器 | 左栏 + 工作区，其下是设备链 | 右侧面板]。 */
import TopBar from "./TopBar.vue";
import TopProgressBar from "./TopProgressBar.vue";
import TransportBar from "./TransportBar.vue";
import WindowControls from "./WindowControls.vue";
import DevDrawer from "./DevDrawer.vue";
import ToolDock from "./ToolDock.vue";
import { isLinux, isTauri, isWindows } from "@/utils/platform";

defineProps<{
  aiActive: boolean;
  /** 顶边进度条的状态：由 `App.vue` 决定现在该显示哪个长任务（导入 / 导出）。 */
  jobBar: { active: boolean; pct: number | null; label: string };
}>();
const emit = defineEmits<{
  (e: "import"): void;
  (e: "importAudio"): void;
  (e: "new"): void;
  (e: "history"): void;
  (e: "save"): void;
  (e: "saveAs"): void;
  (e: "export"): void;
  (e: "rename"): void;
  (e: "shortcuts"): void;
}>();

/** 只有 Windows / Linux 需要自绘窗口按钮。 */
const showWindowControls = isTauri() && (isWindows() || isLinux());
</script>

<template>
  <div class="app-root" :class="{ win: showWindowControls }">
    <!-- 窗口按钮：固定在窗口右上角，独立于各栏布局 -->
    <WindowControls v-if="showWindowControls" class="win-layer" />

    <TopBar
      @import="emit('import')"
      @import-audio="emit('importAudio')"
      @new="emit('new')"
      @history="emit('history')"
      @save="emit('save')"
      @save-as="emit('saveAs')"
      @export="emit('export')"
      @rename="emit('rename')"
      @shortcuts="emit('shortcuts')"
    />
    <TransportBar :ai-active="aiActive" />

    <div class="app-body">
      <!-- 长任务进度条（导入 / 导出共用）：绝对定位，不占布局 -->
      <TopProgressBar v-bind="jobBar" />

      <slot name="browser" />
      <div class="app-centre">
        <div class="app-work">
          <slot name="left" />
          <main class="app-main">
            <slot />
            <DevDrawer />
            <!-- 浮动工具岛：中栏右下角的鼠标模式 + 底部窗格开关 -->
            <ToolDock />
          </main>
        </div>
        <slot name="devices" />
      </div>
      <slot name="right" />
    </div>
  </div>
</template>

<style scoped>
.app-root {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100vh;
  overflow: hidden;
  background-color: var(--app-bg);
  color: rgb(var(--md-on-surface));
  /* 窗口按钮占位宽度：由 .win 打开 */
  --win-reserve: 0px;
}
.app-root.win {
  /* 3 个 34px 圆形按钮 + 2px 间距 + 10px 右边距 */
  --win-reserve: 114px;
}
/* 窗口按钮层：贴窗口右上角，压在所有面板之上 */
.win-layer {
  position: absolute;
  top: 0;
  right: 10px;
  height: 38px;
  z-index: 60;
}
.app-body {
  position: relative;
  flex: 1;
  min-height: 0;
  min-width: 0;
  display: flex;
}
.app-centre {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
}
.app-work {
  flex: 1;
  min-height: 0;
  display: flex;
}
.app-main {
  position: relative;
  flex: 1;
  min-height: 0;
  min-width: 0;
  display: flex;
  overflow: hidden;
  /* 底色 + 一层极淡的环境光（见 main.css 的 `--app-wash`）：
     左上是强调色、右下是第三色，让网格后面不再是一块死板的纯色。 */
  background-color: var(--app-card);
  background-image: var(--app-wash);
  background-repeat: no-repeat;
}
</style>
