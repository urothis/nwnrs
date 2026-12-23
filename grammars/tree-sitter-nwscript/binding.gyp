{
  "targets": [
    {
      "target_name": "tree_sitter_nwscript_binding",
      "dependencies": [
        "<!(node -p \"require('node-addon-api').targets\"):node_addon_api_except"
      ],
      "sources": [
        "bindings/node/binding.cc",
        "src/parser.c"
      ],
      "include_dirs": [
        "src"
      ],
      "cflags_c": ["-std=c11"]
    }
  ]
}
