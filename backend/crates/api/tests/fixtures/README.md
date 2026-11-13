# Test fixtures

Synthetic values, no real data or credentials.

- `bccr/` — responses shaped like the BCCR SDDE REST API ("Estándar API SDDE", in force
  2025-04-07): `GET …/indicadoresEconomicos/{317|318}/series?fechaInicio=yyyy/mm/dd&fechaFin=…`
  answers `{estado, mensaje, datos: [{codigoIndicador, nombreIndicador, series: [{fecha, valorDatoPorPeriodo}]}]}`.
  `series_error.json` is the `estado: false` shape. `recorded_317.json` / `recorded_318.json`, when
  present, come from `coincraft-cli fx-fetch --record` (public rates only, no token, no headers).
- `fx_json/` — an invented generic JSON API for the `json` FX source kind:
  items at `data.rates`, fields `d` (date), `compra` (buy), `venta` (sell), values as numbers or
  numeric strings.
