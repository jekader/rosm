;; Example ROSM WASM plugin: settings, commands and logging (ADR-031).
;; Written as WAT so the host tests need no wasm32 target. See
;; rust/gui/DESIGN.md, section Plugins, for the ABI.
;;
;; The guest keeps a `greeting` setting: validate stores a default when the
;; key is missing, and the `greet` command logs a line, records
;; `last-command`, and asks the host for two allow-listed actions.
(module
  (import "env" "log" (func $log (param i32 i32 i32)))
  (import "env" "get_setting" (func $get (param i32 i32) (result i64)))
  (import "env" "set_setting" (func $set (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1 4)

  ;; metadata
  (data (i32.const 512) "settings-commands")
  (data (i32.const 529) "Settings commands")

  ;; setting keys and values
  (data (i32.const 1024) "greeting")
  (data (i32.const 1032) "Hello from WAT")
  (data (i32.const 1046) "last-command")
  (data (i32.const 1058) "greet")

  ;; log lines
  (data (i32.const 1063) "settings-commands: validate")
  (data (i32.const 1090) "settings-commands: greet")

  ;; command list and the result of running `greet`
  (data (i32.const 2048) "[{\"id\":\"greet\",\"title\":\"Greet\",\"shortcut\":\"Ctrl+Alt+G\"}]")
  (data (i32.const 4096) "{\"actions\":[{\"action\":\"status\",\"text\":\"Greeted from WAT\"},{\"action\":\"message\",\"text\":\"Hello from the WAT guest\"}]}")

  ;; A bump allocator: the host reserves the input buffer and the
  ;; get_setting scratch area through this export.
  (global $next (mut i32) (i32.const 8192))
  (func (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $next))
    (global.set $next (i32.add (global.get $next) (i32.add (local.get $len) (i32.const 16))))
    (local.get $ptr))

  (func (export "plugin_id") (result i64)
    (i64.const 0x0000020000000011))

  (func (export "plugin_name") (result i64)
    (i64.const 0x0000021100000011))

  (func (export "validate") (param $ptr i32) (param $len i32) (result i64)
    (local $value i64)
    (local.set $value (call $get (i32.const 1024) (i32.const 8)))
    ;; length 0 means the key is not set yet
    (if (i64.eq (i64.and (local.get $value) (i64.const 0xFFFFFFFF)) (i64.const 0))
      (then (drop (call $set (i32.const 1024) (i32.const 8)
                              (i32.const 1032) (i32.const 14)))))
    (call $log (i32.const 1) (i32.const 1063) (i32.const 27))
    (i64.const 0))

  (func (export "map_overlays") (param i32 i32) (result i64)
    (i64.const 0))

  (func (export "commands") (result i64)
    (i64.const 0x0000080000000038))

  (func (export "run_command")
    (param $id i32) (param $id_len i32) (param $ctx i32) (param $ctx_len i32) (result i64)
    ;; Only the exported `greet` command does anything: the id must be
    ;; exactly "greet" (5 bytes, little-endian loads).
    (if (i32.and
          (i32.eq (local.get $id_len) (i32.const 5))
          (i32.and
            (i32.eq (i32.load (local.get $id)) (i32.const 0x65657267))
            (i32.eq (i32.load8_u (i32.add (local.get $id) (i32.const 4)))
                    (i32.const 0x74))))
      (then
        (drop (call $set (i32.const 1046) (i32.const 12)
                         (i32.const 1058) (i32.const 5)))
        (call $log (i32.const 1) (i32.const 1090) (i32.const 24))
        (return (i64.const 0x0000100000000072))))
    (i64.const 0)))
