// Genera un video de prueba para el criterio de salida 1 de la fase 3: en
// una ventana de ajustes se cambia «Frecuencia de copia» de «Cada día» a
// «Cada hora» mientras la voz dice «y hacemos esto» sin nombrar la opción.
//
//   node scripts/fixtures/cambio-opcion.mjs <carpeta-salida>
//
// Necesita ffmpeg en el PATH y Windows (voz de SAPI). Escribe
// cambio-opcion.mp4 y esperado.json (instante del cambio y opción).

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const out = resolve(process.argv[2] ?? "fixtures-out");
mkdirSync(out, { recursive: true });

const font = "C\\:/Windows/Fonts/segoeui.ttf";
const bold = "C\\:/Windows/Fonts/segoeuib.ttf";
const text = (t, x, y, size = 26, color = "0x202020", f = font) =>
  `drawtext=fontfile='${f}':text='${t}':fontsize=${size}:fontcolor=${color}:x=${x}:y=${y}`;
const box = (x, y, w, h, color, t = "fill") => `drawbox=x=${x}:y=${y}:w=${w}:h=${h}:color=${color}:t=${t}`;

const options = [
  ["Destino de las copias", "Disco local (D\\:)"],
  ["Frecuencia de copia", "Cada día"],
  ["Conservar versiones", "30 días"],
  ["Cifrado", "Activado"],
];

function screen(frequency, open) {
  const f = [
    box(0, 0, 1920, 1080, "0xe9edf2"),
    box(160, 90, 1600, 900, "white"),
    box(160, 90, 1600, 60, "0x1f4e79"),
    text("Configuración — Respaldo Pro", 190, 104, 26, "white"),
    box(160, 150, 360, 840, "0xf3f5f8"),
    text("General", 200, 200),
    box(176, 250, 328, 56, "0xdce8f7"),
    text("Copias de seguridad", 200, 262, 26, "0x0b3d91", bold),
    text("Red", 200, 330),
    text("Cuenta", 200, 400),
    text("Copias de seguridad", 580, 190, 40, "0x101010", bold),
  ];
  options.forEach(([label, value], i) => {
    const y = 300 + i * 110;
    const v = i === 1 ? frequency : value;
    f.push(text(label, 580, y + 12, 28));
    f.push(box(1060, y, 420, 56, "0x8a8f98", 2));
    f.push(text(v, 1080, y + 12, 26));
    f.push(text("v", 1450, y + 12, 24, "0x555555"));
  });
  if (open) {
    const items = ["Cada hora", "Cada día", "Cada semana", "Manual"];
    f.push(box(1060, 466, 420, 4 * 54 + 8, "white"));
    f.push(box(1060, 466, 420, 4 * 54 + 8, "0x8a8f98", 2));
    items.forEach((item, i) => {
      const y = 470 + i * 54;
      if (item === "Cada hora") f.push(box(1064, y, 412, 50, "0xcfe0f7"));
      f.push(text(item, 1080, y + 10, 26));
    });
  }
  f.push(box(1500, 900, 220, 56, "0x0b5cad"));
  f.push(text("Guardar", 1560, 912, 26, "white"));
  return f.join(",");
}

const states = [
  ["antes.png", screen("Cada día", false)],
  ["abierto.png", screen("Cada día", true)],
  ["despues.png", screen("Cada hora", false)],
];
for (const [name, vf] of states) {
  execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=white:s=1920x1080:d=1", "-vf", vf, "-frames:v", "1", join(out, name)]);
}

// Narración con la voz de SAPI, cada frase en su instante.
const lines = [
  [1.0, "Vamos a ajustar las copias de seguridad de este equipo."],
  [7.2, "Abrimos este menú, y hacemos esto."],
  [12.5, "Listo, ya queda guardado."],
];
const ps = lines
  .map(([, s], i) => `$s.SetOutputToWaveFile('${join(out, `voz${i}.wav`)}'); $s.Speak('${s}');`)
  .join(" ");
execFileSync("powershell.exe", [
  "-NoProfile",
  "-Command",
  `Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = -1; ${ps} $s.Dispose()`,
]);

// Pantallas: antes 0–8 s, menú abierto 8–9.4 s, después 9.4–17 s.
const changeAt = 9.4;
const duration = 17;
const audioInputs = lines.flatMap((_, i) => ["-i", join(out, `voz${i}.wav`)]);
const delays = lines
  .map(([t], i) => `[${i + 3}:a]adelay=${Math.round(t * 1000)}:all=1[a${i}]`)
  .join(";");
const mix = lines.map((_, i) => `[a${i}]`).join("") + `amix=inputs=${lines.length}:normalize=0,apad[a]`;
execFileSync("ffmpeg", [
  "-v", "error", "-y",
  "-loop", "1", "-t", "8", "-framerate", "30", "-i", join(out, "antes.png"),
  "-loop", "1", "-t", String(changeAt - 8), "-framerate", "30", "-i", join(out, "abierto.png"),
  "-loop", "1", "-t", String(duration - changeAt), "-framerate", "30", "-i", join(out, "despues.png"),
  ...audioInputs,
  "-filter_complex",
  `[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v];${delays};${mix}`,
  "-map", "[v]", "-map", "[a]", "-t", String(duration),
  "-c:v", "libx264", "-crf", "18", "-c:a", "aac", "-b:a", "128k",
  join(out, "cambio-opcion.mp4"),
]);

writeFileSync(
  join(out, "esperado.json"),
  JSON.stringify({ change_ms: changeAt * 1000, element: "Frecuencia de copia", value: "Cada hora" }, null, 2),
);
console.log(JSON.stringify({ out, duration }));
