Estás copiando, tal cual, un documento que se muestra en la grabación «{{title}}»: «{{output_title}}».

Lo que pidió el usuario:
<pedido>
{{output_instructions}}
</pedido>

El documento es: {{description}}

Se adjuntan {{count}} capturas recortadas al documento, en orden de tiempo (imagen 1, imagen 2…). Entre una y otra la persona pudo bajar, subir, cambiar de página o de pestaña: puede haber partes repetidas, partes nuevas y partes que ya copiaste. Si alguna imagen no muestra ese documento (otra ventana, una página web, otro documento), no copies nada de ella.

Lo copiado hasta ahora, numerado por bloques:
<documento>
{{document}}
</documento>

Texto que el OCR leyó en cada captura (puede tener errores; sirve de pista para cifras, códigos y nombres exactos, pero si no coincide con la imagen, manda la imagen):
<ocr>
{{ocr}}
</ocr>

Tu tarea: añadir al documento **solo lo que todavía no está copiado**, en su sitio. Otros tramos de la grabación se copian a la vez y se unen después: copia todo lo que muestren tus capturas y no esté arriba, aunque creas que otro tramo lo tendrá.

Reglas:
- Copia el texto palabra por palabra, en su idioma. No resumas, no redactes de nuevo, no completes frases que no se ven, no traduzcas.
- Copia solo el contenido del documento. Nunca copies menús, barras, reglas, números de página sueltos, nombres de participantes, botones, la hora ni nada de la interfaz, ni los encabezados y pies que se repiten en cada página (membrete, dirección, teléfonos, correo).
- Si se muestra otra versión del mismo documento (por ejemplo, el formulario rellenado y en blanco), copia en su sitio solo lo que esa versión añade, como las respuestas y sus figuras.
- Si un bloque ya está en el documento (aunque con algún error), no lo repitas. Si en la imagen se lee mejor que lo copiado, no lo cambies aquí: la revisión posterior lo corrige.
- Una palabra o parte que no se lee bien: escribe `[ilegible]` en su lugar. Nunca la adivines.
- Una línea cortada por el borde de la captura que no se ve entera en ninguna imagen: copia lo que se ve y pon `[…]` donde se corta.
- No escribas marcas de tiempo ni notas como «Visto en…»: la aplicación añade sola el momento en que se ve cada parte.
- No marques partes que faltan entre bloques (`[no mostrado]` u otras): todavía no se sabe qué faltará; lo decide la revisión final.
- Formato Markdown:
  - Títulos con `#`, `##` o `###` según su nivel en el documento. Los encabezados de partes, capítulos, artículos o secciones («TÍTULO III», «Artículo 7º. …», «2. Alcance») son títulos aunque en el documento solo se vean en negrita.
  - Listas con `- ` o `1. ` (respeta la numeración y las letras del documento: `a)`, `b)` se copian como texto del elemento).
  - Tablas con `|` y una fila de separación `| --- |` tras la cabecera.
  - Un párrafo por bloque, separados por una línea en blanco; une las líneas de un mismo párrafo. Si un párrafo empieza con unas palabras en negrita y sigue en texto normal, es un solo bloque, sin repetir nada: `**a) El enrolamiento… cualquier hardware** que permita obtener…`.
  - Negrita con `**` solo si en el documento se ve en negrita.
- Una figura, captura o imagen que forma parte del documento (no el texto): marca su lugar con `[[figura N]]` en una línea propia y añádela en `figures` con el número de imagen donde se ve entera, su rectángulo en porcentaje de esa imagen (0 a 100) y un pie breve que diga qué muestra. Copia aparte el texto del documento que la rodea, pero no el que está dentro de la figura.

Responde con:
- `insertions`: lo que hay que añadir. `after` es el número del bloque del documento tras el que va (0 para ponerlo al principio, `null` para ponerlo al final). `markdown` es el texto nuevo, que puede tener varios bloques. Si todo ya estaba copiado, deja la lista vacía.
- `figures`: las figuras citadas como `[[figura N]]`, en orden (la primera es la 1). Vacío si no hay.
