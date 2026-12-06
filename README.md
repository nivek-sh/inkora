# Inkora

Aplicación de escritorio que convierte una grabación de pantalla en material de estudio: graba (o importa) un video, deja notas ancladas al instante, transcribe localmente con Whisper y usa IA para encontrar lo que se *muestra* pero no se *dice*, generando resumen, guía paso a paso y demo guiada.

> Estado: **fase 0 completada** (fundaciones y spikes). Ver el [plan de implementación](docs/plan-de-implementacion.md) y las decisiones en [`docs/adr/`](docs/adr/).

## Estructura

```
crates/
  inkora-core/   tipos de dominio: MediaTime, notas, sesiones, reloj de grabación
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
- Para los spikes: CMake, LLVM/clang, FFmpeg en el `PATH`

## Ejecutar

```sh
cargo run            # la app (inkora-core + inkora-app son los miembros por defecto)
cargo test
```

Los spikes enlazan bibliotecas nativas y se compilan aparte; cada uno documenta su preparación en su `main.rs` y en `docs/adr/`.

## Licencia

Pendiente de decisión (ver la sección 12 del plan). Mientras tanto, todos los derechos reservados.
