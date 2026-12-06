# ADR 0001: Reproductor de video dentro de GPUI

- Estado: aceptada (revisar en fase 1)
- Fecha: 2026-12-06

## Contexto

Inkora necesita reproducir el video con audio dentro de la ventana GPUI, saltar con precisión al instante de una nota y permitir escribir mientras se reproduce. GPUI no trae un reproductor.

## Opciones consideradas

1. **libmpv, render por software (`sw`)**: mpv convierte y escala cada cuadro en CPU a un buffer BGRA; GPUI lo muestra como `RenderImage`. Todo queda dentro del árbol de GPUI.
2. **libmpv en ventana hija nativa (`wid`)**: mpv dibuja con su renderer GPU (y decodificación por hardware) en un `HWND` hijo colocado sobre el área del reproductor.
3. FFmpeg propio + `cpal`: descartado para el spike; obliga a reimplementar sincronía A/V, que mpv ya resuelve.

libmpv se carga en tiempo de ejecución con `libloading` (`spikes/s1-player/src/mpv.rs`), sin bibliotecas de importación para MSVC.

## Mediciones

Equipo: i5-12600K (16 hilos), 32 GB, RTX 4060 Ti 8 GB, Windows 11. libmpv `20261204-git-97f1d50712` (shinchiro). Video: 1920×1080 H.264 30 fps + AAC, 120 s.

```text
cargo run -p s1-player --release -- vendor/samples/test-1080p30.mp4 <sw|wid> --auto
```

34 s de reproducción con 5 saltos exactos (`seek <t> absolute+exact`).

| | `sw` (destino 1280×720) | `wid` |
|---|---|---|
| Cuadros mostrados | 988 en 34 s (29,1 fps) | mpv: 30 fps estimados |
| Cuadros perdidos (mpv) | 0 | 0 |
| CPU del proceso | **67–91 % de un núcleo** (2 corridas) | **30 % de un núcleo** |
| Error al saltar | 0 a +55 ms | +33 a +55 ms |
| Latencia del salto | 88–368 ms | 53–255 ms |

El error se mide leyendo `time-pos` cuando `seeking` pasa a falso, así que incluye 1–2 cuadros de reproducción posteriores: el salto cae en el cuadro correcto.

**Prueba manual (usuario):** en modo `wid` escribir notas mientras corre el video se siente fluido y saltar a una nota funciona. En modo `sw` los saltos se perciben más lentos, coherente con las latencias medidas. Hallazgo de UI: las notas no ajustaban el texto y el campo era de una sola línea; corregido con burbujas que ajustan el texto y un área de texto que crece (Enter guarda, Shift+Enter nueva línea).

## Decisión

Usar **libmpv en ventana hija (`wid`)** como reproductor principal desde la fase 1:

- La mitad de CPU y no depende de la resolución de la ventana; el modo `sw` escalaría mal a 1440p o 4K.
- Decodificación por hardware y saltos más rápidos.

Mantener el modo `sw` para casos en que haga falta dibujar encima del video (por ejemplo, la demo guiada con *hotspots*) o generar miniaturas.

## Consecuencias

- GPUI no puede dibujar sobre el video en modo `wid`: menús, popovers o diálogos que caigan sobre el área quedan ocultos. Mitigación: ocultar la ventana hija mientras hay un overlay abierto, y mantener marcadores y controles fuera del área del video.
- Hay que reposicionar la ventana hija en cada layout (ya resuelto con un `canvas` que reporta sus bounds).
- A futuro: esta versión de libmpv expone un backend de render **Direct3D 11** (`MPV_RENDER_PARAM_D3D11_INIT_PARAMS`), y GPUI en Windows usa D3D11. Compartir la textura daría lo mejor de ambos modos (GPU y capas de GPUI). Evaluarlo cuando la demo guiada lo necesite.
- libmpv (GPL/LGPL según build) se distribuye como `libmpv-2.dll`; compatible con la licencia GPL prevista.
