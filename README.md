# Inkora

Aplicación de escritorio que convierte una grabación de pantalla en material de estudio: graba (o importa) un video, deja notas ancladas al instante, transcribe localmente con Whisper y usa IA para encontrar lo que se *muestra* pero no se *dice*, generando resumen, guía paso a paso y demo guiada.

> Estado: **fase 2 completada** (transcripción local). Ver el [plan de implementación](docs/plan-de-implementacion.md) y las decisiones en [`docs/adr/`](docs/adr/).

## Qué hace hoy

- Importar un video o audio (botón, arrastrar a la ventana o `inkora <archivo>`), con instrucciones opcionales para la IA.
- Reproducirlo dentro de la app (libmpv) y escribir notas tipo chat ancladas al instante en que empiezas a escribir.
- Saltar a una nota desde el panel o desde su marca en la línea de tiempo.
- Transcribir el audio en el propio equipo con Whisper (GPU si la build lo incluye). Corre en segundo plano desde el archivo: puedes minimizar Inkora, abrir otra sesión o no reproducir el video. Progreso en la barra de tareas; si cierras a mitad, sigue donde quedó al volver a abrir.
- Panel de transcripción que sigue al reproductor; clic en una línea para saltar.
- Búsqueda en la transcripción y las notas (sin distinguir tildes ni mayúsculas).
- Las sesiones quedan guardadas en SQLite; al abrir la app vuelve la última.

## Estructura

```
crates/
  inkora-core/   tipos de dominio: MediaTime, notas, sesiones, instrucciones, reloj de grabación
  inkora-store/  SQLite con migraciones y carpeta por sesión
  inkora-media/  ffprobe, ffmpeg (audio), huella de archivos y reproductor libmpv
  inkora-transcribe/  whisper.cpp: modelos (descarga verificada), bloques y motor
  inkora-pipeline/    cola de trabajos en segundo plano, reanudable
  inkora-app/    aplicación GPUI (binario `inkora`)
spikes/
  s1-player/     video con audio dentro de GPUI (libmpv)
  s2-capture/    grabación con libobs: pantalla + audio del sistema + micrófono
  s3-whisper/    transcripción local con whisper.cpp, cronometrada
docs/
  plan-de-implementacion.md
  adr/           decisiones de arquitectura
```

## Requisitos (Windows 11)

- Rust (fijado en `rust-toolchain.toml`, se instala solo con rustup)
- Visual Studio 2022 Build Tools con el workload de C++
- Binarios nativos en `vendor/` (no se versionan):
  - `vendor/mpv/libmpv-2.dll`: build de libmpv para Windows x86_64 (por ejemplo, `mpv-dev-x86_64-*.7z` de shinchiro).
  - `vendor/ffmpeg/ffprobe.exe` y `ffmpeg.exe`, o tenerlos en el `PATH`.
  - También se pueden indicar con `INKORA_LIBMPV`, `INKORA_FFPROBE` e `INKORA_FFMPEG`.
- CMake y LLVM/clang (whisper.cpp se compila con el proyecto). Si `LIBCLANG_PATH` no se detecta solo: `C:\Program Files\LLVM\bin`.
- Modelos de Whisper: se descargan solos la primera vez en `%APPDATA%\Inkora\models` (o en `INKORA_MODELS_DIR`). `INKORA_WHISPER_MODEL` elige otro del catálogo.
- Para la build con GPU NVIDIA: CUDA Toolkit, con `CUDA_PATH` y la variable versionada (p. ej. `CUDA_PATH_V13_5`) definidas.

## Ejecutar

```sh
cargo run                          # la app (Whisper en CPU)
cargo run --release --features cuda --target-dir target/cuda   # Whisper en GPU NVIDIA
cargo run -- ruta/al/video.mp4     # abre el formulario de importación
cargo test
```

Los datos se guardan en `%APPDATA%\Inkora` (`inkora.db`, `sessions\<id>\` y `models\`). Para probar sin tocarlos, define `INKORA_DATA_DIR` con otra carpeta.

Los spikes enlazan bibliotecas nativas y se compilan aparte; cada uno documenta su preparación en su `main.rs` y en `docs/adr/`.

## Licencia

Pendiente de decisión (ver la sección 12 del plan). Mientras tanto, todos los derechos reservados.
