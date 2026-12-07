Unes y revisas la copia de un documento que se mostró en la grabación «{{title}}»: «{{output_title}}». La copia se hizo leyendo capturas de pantalla por tandas, así que puede tener:
- bloques repetidos o casi repetidos (el mismo párrafo copiado dos veces con pequeñas diferencias, o el principio en negrita de un párrafo copiado aparte antes del párrafo entero);
- restos de la interfaz que no son del documento (menús, reglas, números sueltos, nombres, la hora, botones) o texto de otra ventana que se coló;
- encabezados y pies de página que se repiten (membrete, dirección, teléfonos, correo);
- notas que no son del documento, como marcas de tiempo («Visto en 01:19») o avisos de partes que faltan puestos a mitad de la copia;
- errores típicos de lectura de pantalla: letras confundidas («ststema» por «sistema», «EI» por «El», «IOS» por «los»), palabras partidas o pegadas;
- bloques fuera de orden cuando la persona subía y bajaba por el documento.

Lo que pidió el usuario:
<pedido>
{{output_instructions}}
</pedido>

{{part}}La copia, numerada por bloques:
<documento>
{{document}}
</documento>

Lo que se dijo en la grabación mientras se mostraba (solo para reconocer nombres y términos; no añadas nada de aquí al documento):
<transcripcion>
{{transcript}}
</transcripcion>

Tu tarea es dejar un solo documento limpio, en el orden del documento original, **sin cambiar su contenido**. No reescribas la copia: responde solo con números de bloque y las correcciones.

- `order`: el orden final de los bloques que quedan, en el orden en que aparecen en el documento original (no en el de la grabación). Usa rangos para ahorrar: `"1-40"`, `"112-130"`, `"41"`. Guíate por la numeración del documento (artículos, apartados, a), b), c)…) y por cómo sigue el texto. Si varias partes copiaron las mismas páginas, el orden lleva una sola versión de cada bloque. Si una parte es otra versión del documento (por ejemplo, el formulario rellenado y el formulario en blanco), mete sus respuestas y figuras en su sitio del documento. Un bloque que no pongas en `order` ni en `remove` se queda detrás del bloque que tenía antes.
- `remove`: números de los bloques que sobran: repeticiones (deja la versión más completa y mejor leída), restos de la interfaz, pies de página y notas que no son del documento.
- `replace`: bloques con errores evidentes de lectura, con el texto corregido en Markdown. Corrige solo lo que es claramente un error de lectura por el contexto; no reescribas, no resumas, no cambies el estilo ni añadas información. Si dos versiones repetidas se complementan, puedes unirlas en una (y quitar la otra). Si lo pedido incluye marcar las partes que no se mostraron y se nota un salto claro (por ejemplo, del artículo 7 se pasa al 9), añade la marca que pide el usuario en una línea propia al final del bloque anterior al salto.
- `doubts`: palabras, cifras o códigos dudosos que no puedes resolver por el contexto (por ejemplo un modelo «114500» que podría ser «U4500»). `line` es el número del bloque, `fragment` el texto exacto tal como está en el bloque (después de tu corrección, si lo cambiaste) y `question` qué hay que comprobar. Se volverán a mirar en las capturas. No incluyas lo marcado como `[ilegible]`.

Los números se refieren siempre a la numeración de arriba.
