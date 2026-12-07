// Genera un video de prueba: un documento de 3 páginas que se desplaza en
// pantalla con una cinta de opciones y una barra de estado fijas, y el texto
// esperado para medir la reconstrucción (criterio de salida 2 de la fase 3).
//
//   node scripts/fixtures/documento-desplazado.mjs <carpeta-salida>
//
// Necesita ffmpeg en el PATH. Escribe documento.mp4 y esperado.txt.

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const out = resolve(process.argv[2] ?? "fixtures-out");
mkdirSync(out, { recursive: true });

const words = (
  "el la los las un una de del en con por para sobre entre desde hasta según " +
  "proyecto informe servidor configuración usuario sistema datos archivo red " +
  "puerto acceso cambio opción ventana proceso equipo tarea revisión resultado " +
  "análisis versión registro sesión mensaje política seguridad copia respaldo " +
  "instalación período presupuesto reunión acuerdo responsable seguimiento " +
  "aplica revisa confirma actualiza permite mantiene define describe incluye " +
  "nuevo anterior siguiente principal general técnico necesario disponible " +
  "rápido estable común mínimo máximo semanal mensual interno externo"
).split(" ");

let seed = 42;
const rand = () => ((seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648);
const pick = (a) => a[Math.floor(rand() * a.length)];

function sentence() {
  const n = 8 + Math.floor(rand() * 10);
  const w = Array.from({ length: n }, () => pick(words));
  if (rand() < 0.3) w.splice(3 + Math.floor(rand() * 4), 0, String(10 + Math.floor(rand() * 9000)));
  const s = w.join(" ");
  return s[0].toUpperCase() + s.slice(1) + (rand() < 0.15 ? ":" : ".");
}

const paragraphs = [];
for (let section = 1; section <= 8; section++) {
  const title = pick(words);
  paragraphs.push(`${section}. ${title[0].toUpperCase()}${title.slice(1)} ${pick(words)}`);
  const n = 2 + Math.floor(rand() * 2);
  for (let p = 0; p < n; p++) {
    paragraphs.push(Array.from({ length: 3 + Math.floor(rand() * 4) }, sentence).join(" "));
  }
}

// Ajuste de línea a 90 caracteres, como lo haría el procesador de texto.
function wrap(text, width = 90) {
  const lines = [];
  let line = "";
  for (const w of text.split(" ")) {
    if (line && (line + " " + w).length > width) {
      lines.push(line);
      line = w;
    } else line = line ? line + " " + w : w;
  }
  if (line) lines.push(line);
  return lines;
}

const docLines = [];
for (const p of paragraphs) {
  docLines.push(...wrap(p), "");
}
writeFileSync(join(out, "esperado.txt"), paragraphs.join("\n\n") + "\n");
writeFileSync(join(out, "documento.txt"), docLines.join("\n"));

const font = "C\\:/Windows/Fonts/calibri.ttf";
// Calibri a 22 px mide 27 px de alto; line_spacing añade el resto.
const lineH = 38;
const tallH = docLines.length * lineH + 240;
const view = 880;
const speed = 160; // px/s
const scroll = tallH - view;
const dur = Math.ceil(2 + scroll / speed + 2);

const txt = join(out, "documento.txt").replaceAll("\\", "/").replace(":", "\\:");
execFileSync("ffmpeg", [
  "-v", "error", "-y",
  "-f", "lavfi", "-i", `color=c=0xd8d8d8:s=1920x${tallH}:d=1`,
  "-vf",
  `drawbox=x=440:y=40:w=1040:h=${tallH - 80}:color=white:t=fill,` +
    `drawtext=fontfile='${font}':textfile='${txt}':expansion=none:fontsize=22:` +
    `line_spacing=${lineH - 27}:fontcolor=0x202020:x=520:y=120`,
  "-frames:v", "1", join(out, "documento-alto.png"),
]);

const chrome =
  `drawbox=x=0:y=0:w=1920:h=160:color=0x2b579a:t=fill,` +
  `drawtext=fontfile='${font}':text='Archivo   Inicio   Insertar   Diseño   Referencias   Revisar   Vista':` +
  `fontsize=24:fontcolor=white:x=40:y=30,` +
  `drawbox=x=0:y=80:w=1920:h=80:color=0xf3f3f3:t=fill,` +
  `drawtext=fontfile='${font}':text='Pegar   Calibri   11   Negrita   Cursiva   Subrayado   Estilos':` +
  `fontsize=22:fontcolor=0x333333:x=40:y=108,` +
  `drawbox=x=0:y=1040:w=1920:h=40:color=0xf3f3f3:t=fill,` +
  `drawtext=fontfile='${font}':text='Página 1 de 3     Español (México)     100 %':expansion=none:` +
  `fontsize=20:fontcolor=0x333333:x=40:y=1050`;

execFileSync("ffmpeg", [
  "-v", "error", "-y",
  "-f", "lavfi", "-i", `color=c=0xd8d8d8:s=1920x1080:r=30:d=${dur}`,
  "-loop", "1", "-framerate", "30", "-i", join(out, "documento-alto.png"),
  "-filter_complex",
  `[1:v]crop=1920:${view}:0:'min(max(0\\,(t-2)*${speed})\\,${scroll})'[doc];` +
    `[0:v][doc]overlay=0:160:shortest=1,${chrome},format=yuv420p[v]`,
  "-map", "[v]", "-t", String(dur), "-c:v", "libx264", "-crf", "20",
  join(out, "documento.mp4"),
]);

console.log(JSON.stringify({ out, lines: docLines.length, duration: dur }));
