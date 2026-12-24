export const ROW_HEIGHT = 28;
const MAX_HEIGHT = 30_000_000;
const OVERSCAN = 8;
const MAX_ROWS = 192;

// 超出 WebView 单个布局元素的高度限制时压缩滚动轨道，行高保持不变。
export function keyWindow(total: number, scrollTop: number, height: number) {
  const full = total * ROW_HEIGHT;
  const track = Math.min(full, MAX_HEIGHT);
  const physical = Math.max(0, Math.min(scrollTop, track - height));
  const logical = full > track && track > height
    ? physical * (full - height) / (track - height)
    : physical;
  const first = Math.floor(logical / ROW_HEIGHT);
  const offset = Math.max(0, first - OVERSCAN);
  const limit = Math.min(MAX_ROWS, Math.ceil(height / ROW_HEIGHT) + 1 + OVERSCAN * 2);
  return { track, offset, limit, first, shift: physical - logical };
}
