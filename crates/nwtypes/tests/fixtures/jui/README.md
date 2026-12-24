# JUI fixtures

These seven windows came from `generate_fixtures.nss` using `nw_inc_nui.nss`
on NWN:EE build `8193.37-17`. Change the builder and recapture the JSON together.
Compare structure, ignoring whitespace and object key order. Packing removes
the final `.json` from `.jui.json`.

Check the builder without running the game.

```sh
nwnrs compile --simulate --root /path/to/NWN \
  crates/nwtypes/tests/fixtures/jui/generate_fixtures.nss
```

Each window centers a fixed-size bordered box using flexible spacers.

1. `01_minimal_window.jui.json` — minimal valid window and new-document baseline.
2. `02_static_controls.jui.json` — literal layouts, widgets, IDs and common styles.
3. `03_layout_constraints.jui.json` — nested sizing, spacing, scrolling and window constraints.
4. `04_bind_driven.jui.json` — bound window/widget values and bind formatting flags.
5. `05_lists_collections.jui.json` — list templates, combo entries, options and tabs.
6. `06_resources_localization.jui.json` — StrRefs, fonts, images, regions and tooltips.
7. `07_chart_drawlist.jui.json` — charts and all eight current draw-list primitives.

Supply sample bind values for fixture 4 at preview time. Fixture 6 uses the
installed `nui_test` skin and `(monospace)` font alias. `jui_missing_image`
should remain unresolved.

Keep malformed JSON, duplicate keys and wrong types in separate negative tests.
The engine cannot emit malformed JSON or preserve duplicate keys.
