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

const trip = document.querySelector("#mailTrip");
if (trip?.beginElement && "IntersectionObserver" in window) {
  const svg = trip.ownerSVGElement;
  const path = trip.querySelector("mpath");
  const routes = [...svg.querySelectorAll(".flow-lines use")].map(line => line.getAttribute("href"));
  const toggle = document.querySelector(".flow-toggle");
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let visible = false;
  let paused = false;
  let round = -1;

  function depart() {
    round = (round + 1) % routes.length;
    path.setAttribute("href", routes[round]);
    trip.beginElement();
  }

  function syncMotion() {
    toggle.hidden = reduced.matches;
    if (paused || reduced.matches || document.hidden || !visible) {
      svg.pauseAnimations();
    } else {
      svg.unpauseAnimations();
      if (round === -1) depart();
    }
  }

  trip.addEventListener("endEvent", depart);
  toggle.addEventListener("click", () => {
    paused = !paused;
    toggle.textContent = paused ? "播放动效" : "暂停动效";
    syncMotion();
  });
  document.addEventListener("visibilitychange", syncMotion);
  reduced.addEventListener("change", syncMotion);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    syncMotion();
  }).observe(svg);
  syncMotion();
}
