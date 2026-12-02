# Lectura sin conexión

CoinCraft puede guardar en este dispositivo una copia de los movimientos que descargues explícitamente, disponible solo para lectura. El acceso sin conexión es opcional y no sustituye una copia de seguridad.

## Configuración en línea

1. Inicia sesión mientras tengas conexión con tu servidor de CoinCraft.
2. En **Configuración → General**, activa la lectura sin conexión y descarga el período ofrecido.
3. Mantén la aplicación abierta hasta que termine la descarga. También puedes descargar períodos adicionales desde el selector de períodos.

La aplicación y los datos deben haberse cargado al menos una vez con conexión. El primer inicio de sesión, un dispositivo nuevo o un período que no se haya descargado requieren conexión. Después de una descarga correcta, puedes consultar los movimientos guardados cuando el servidor no esté disponible. La aplicación muestra el rango descargado y la hora de la última actualización.

El icono junto a la campana de avisos muestra el estado de la conexión; selecciónalo para ver el detalle. Se pone ámbar cuando la conexión se ha cortado tres o más veces en 10 minutos y vuelve a verde tras 10 minutos sin cortes.

La descarga consulta varios endpoints del servidor durante un intervalo; no es una única transacción en el servidor. CoinCraft publica la copia local solo cuando todas las consultas solicitadas terminan correctamente. Si falla una actualización, conserva la última copia completa y muestra su hora de actualización anterior.

## Funciones disponibles

El modo sin conexión es de solo lectura. Puedes consultar los movimientos descargados y usar la búsqueda y los filtros locales. Solo se muestra un total si CoinCraft tiene un resumen exacto guardado para el período solicitado; para un rango parcial o filtros sin un resumen exacto, se muestran los movimientos sin estimar un total. Si el período no está cubierto, se indica que no está disponible.

Crear o cambiar movimientos, transferencias, cuentas, presupuestos u otros datos requiere el servidor. Los cambios sin conexión no se ponen en cola ni se guardan para enviarlos después.

## Privacidad y actualización

Los datos descargados se guardan en el almacenamiento local de este navegador (IndexedDB). CoinCraft no los cifra. Activa esta función solo en un dispositivo y perfil de navegador de confianza; otras personas con acceso a ese perfil podrían consultar los datos descargados. El navegador puede borrar o desalojar esos datos, así que conserva tus copias de seguridad habituales.

Cuando tengas conexión, actualiza los períodos descargados para obtener datos y permisos vigentes. La información consultada sin conexión puede estar desactualizada, incluidos los cambios de acceso a cuentas compartidas desde la última actualización. Cerrar sesión o desactivar la lectura sin conexión elimina los datos descargados de este navegador. Iniciar sesión, descargar y actualizar requieren conexión. Si cierras sesión sin conexión, se borra la copia guardada, pero la sesión del servidor no termina hasta que una solicitud de cierre llega al servidor.
