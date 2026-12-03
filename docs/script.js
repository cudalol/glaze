const look = document.getElementById("look");
for (const input of document.querySelectorAll("[name=look]")) {
  input.addEventListener("change", () => {
    look.src = `img/${input.value}.webp`;
    look.alt = `Appearance settings in the ${input.parentElement.textContent.trim()} theme`;
  });
}

// The comparison. The video holds both versions, one above the other, so they can't drift apart.
const canvas = document.getElementById("demo");
const c = canvas.getContext("2d");
const video = document.getElementById("clip");
const split = document.getElementById("split");
const line = document.getElementById("line");
const pause = document.getElementById("pause");
const W = canvas.width;
const H = canvas.height;

function draw() {
  line.style.left = `${split.value}%`;
  if (video.readyState < 2) return;
  const cut = Math.round((split.value / 100) * W);
  if (cut > 0) c.drawImage(video, 0, 0, cut, H, 0, 0, cut, H);
  if (cut < W) c.drawImage(video, cut, H, W - cut, H, cut, 0, W - cut, H);
}

let wanted = !matchMedia("(prefers-reduced-motion: reduce)").matches;
let visible = true;
let running = false;
function frame() {
  draw();
  running = !video.paused;
  if (running) requestAnimationFrame(frame);
}
function update() {
  pause.textContent = wanted ? "Pause" : "Play";
  if (wanted && visible) {
    video.play().catch((e) => {
      // Scrolling away interrupts a start; only a browser that forbids it needs the button.
      if (e.name !== "NotAllowedError") return;
      wanted = false;
      pause.textContent = "Play";
    });
  } else {
    video.pause();
  }
}
video.addEventListener("play", () => {
  if (running) return;
  running = true;
  requestAnimationFrame(frame);
});
video.addEventListener("loadeddata", draw);
pause.addEventListener("click", () => {
  wanted = !wanted;
  update();
});
split.addEventListener("input", draw);
new IntersectionObserver(([entry]) => {
  visible = entry.isIntersecting;
  update();
}).observe(canvas);
draw();
