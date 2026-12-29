const button = document.getElementById("copy-example");
const status = document.getElementById("copy-status");
const example = document.getElementById("example-text");
button?.addEventListener("click", async () => {
  const text = example.textContent || "";
  try {
    if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
    await navigator.clipboard.writeText(text);
    status.textContent = "已复制";
  } catch {
    // Static file previews and insecure origins may not permit clipboard writes.
    const selection = window.getSelection();
    if (!selection) { status.textContent = "请手动选择并复制示例"; return; }
    const range = document.createRange();
    range.selectNodeContents(example);
    selection.removeAllRanges();
    selection.addRange(range);
    status.textContent = "已选中，请手动复制";
  }
});
