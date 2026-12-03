// With a custom domain, write your repository here, for example "name/glaze".
// On name.github.io/glaze/ it is found automatically.
const REPOSITORY = "";

const owner = location.hostname.match(/^([^.]+)\.github\.io$/)?.[1];
const folder = location.pathname.split("/")[1];
const repository = REPOSITORY || (owner && `${owner}/${folder && !folder.includes(".") ? folder : `${owner}.github.io`}`);
if (repository) {
  for (const a of document.querySelectorAll("[data-download]")) a.href = `https://github.com/${repository}/releases/latest`;
  for (const a of document.querySelectorAll("[data-source]")) a.href = `https://github.com/${repository}`;
}

const look = document.getElementById("look");
for (const input of document.querySelectorAll("[name=look]")) {
  input.addEventListener("change", () => {
    look.src = `img/${input.value}.webp`;
    look.alt = `Appearance settings in the ${input.parentElement.textContent.trim()} theme`;
  });
}

// The comparison: a camera that flicks from side to side, once as it is and once with blended frames.
const canvas = document.getElementById("demo");
const c = canvas.getContext("2d");
const mix = new OffscreenCanvas(canvas.width, canvas.height);
const m = mix.getContext("2d");
const split = document.getElementById("split");
const line = document.getElementById("line");
const pause = document.getElementById("pause");
const scene = new Image();
const BLEND = 24;
const FLICK = 0.42;
const REST = 0.9;

function camera(t) {
  const round = FLICK + REST;
  const n = Math.floor(t / round);
  const x = Math.min((t - n * round) / FLICK, 1);
  return (n + x * x * (3 - 2 * x)) * 520;
}

// The scene and its mirror image side by side repeat without a seam.
function view(to, x) {
  const w = scene.width;
  const at = ((x % (2 * w)) + 2 * w) % (2 * w);
  for (let left = -at, flip = false; left < canvas.width; left += w, flip = !flip) {
    if (left + w <= 0) continue;
    if (flip) {
      to.save();
      to.translate(left + w, 0);
      to.scale(-1, 1);
      to.drawImage(scene, 0, 0);
      to.restore();
    } else {
      to.drawImage(scene, left, 0);
    }
  }
}

function draw(t) {
  const cut = (split.value / 100) * canvas.width;
  view(c, Math.round(camera(t)));
  for (let i = 0; i < BLEND; i++) {
    m.globalAlpha = 1 / (i + 1);
    view(m, camera(t - (i / BLEND) / 30));
  }
  c.drawImage(mix, cut, 0, canvas.width - cut, canvas.height, cut, 0, canvas.width - cut, canvas.height);
  line.style.left = `${split.value}%`;
}

let time = FLICK / 2;
let last = 0;
let playing = !matchMedia("(prefers-reduced-motion: reduce)").matches;
let visible = true;
function frame(now) {
  if (!playing || !visible) return;
  time += Math.min((now - last) / 1000, 0.05);
  last = now;
  draw(time);
  requestAnimationFrame(frame);
}
function run() {
  pause.textContent = playing ? "Pause" : "Play";
  last = performance.now();
  if (playing && visible) requestAnimationFrame(frame);
}
pause.addEventListener("click", () => {
  playing = !playing;
  if (!playing) {
    // Stop in the middle of a flick, where the difference shows.
    time = Math.floor(time / (FLICK + REST)) * (FLICK + REST) + FLICK / 2;
    draw(time);
  }
  run();
});
split.addEventListener("input", () => draw(time));
scene.addEventListener("load", () => {
  draw(time);
  new IntersectionObserver(([entry]) => {
    const was = visible;
    visible = entry.isIntersecting;
    if (visible && !was) run();
  }).observe(canvas);
  run();
});
scene.src = "img/scene.webp";
