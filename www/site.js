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
