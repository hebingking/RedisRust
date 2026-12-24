<script lang="ts">
  import { onMount } from 'svelte';
  import '../app.css';
  import Workspace from '$lib/components/ws/Workspace.svelte';
  import { applyTheme, loadPrefs } from '$lib/stores/workspace';

  onMount(() => {
    // 浅色为默认主题；用户偏好保存在独立的 redisrust-prefs 中
    applyTheme(loadPrefs().theme);
  });
</script>

<Workspace />
