Sesión «{{title}}», duración {{duration}}.

Resultado pedido: «{{output_title}}».
<pedido>
{{output_instructions}}
</pedido>
{{focus}}
Material{{range}}:

<transcripcion>
{{transcript}}
</transcripcion>

<notas>
{{notes}}
</notas>

<momentos>
{{moments}}
</momentos>

<texto_en_pantalla>
{{screen}}
</texto_en_pantalla>

Escribe el resultado pedido como una lista de bloques en orden:

- `type`: `heading`, `paragraph`, `bullet`, `numbered` o `image`.
- `text`: el texto del bloque (Markdown simple: **negrita**, *cursiva*, `código`). Para `image`, el pie de la captura.
- `level`: 1–3 para títulos; `null` en los demás.
- `t`: el instante en que se basa el bloque, o `null`.
- `moment`: para `image`, el número del momento cuya captura va ahí; `null` en los demás.
