# Running NCS bytecode

`VmScript::from_bytes` loads an NCS V1.0 stream. Call `step` for one instruction
or `run` to continue until the script stops. The first call adds an outer return
frame. Returning from it halts execution.

## Offsets and values

`ip` counts bytes from the start of the code section. Branches and calls
use the current instruction as their origin. `sp` and `bp` count four-byte
cells. Return frames live on a separate stack.

Integers (`i32`), floats (`f32`), object IDs (`u32`), strings and engine
structures each occupy one cell. `ScriptString` preserves the original bytes.
Vectors occupy three float cells in x, y, z order.

An engine structure holds an index and either a word or text. Defaults are
zero for most indices and empty text for index 7. Override them with
`Vm::define_engine_structure` and equality with `Vm::define_engine_structure_comparer`.

## Instructions

| Instructions | Behavior |
| --- | --- |
| `NOP` | Advance without changing values. |
| `JMP`, `JSR`, `RET` | Jump, call a function or return to the caller. |
| `JZ`, `JNZ` | Pop an integer and branch on zero or nonzero. |
| `STOREIP`, `STORESTATE` | Save a target offset. `STORESTATE` also copies the first `(global_bytes + stack_bytes) / 4` cells. |
| `RSADD`, `CONST` | Push the default or immediate value selected by the type code. |
| `CPTOPSP`, `CPTOPBP` | Copy cells from a stack or base pointer offset to the top. |
| `CPDOWNSP`, `CPDOWNBP` | Copy the top cells back to an earlier stack location. |
| `INCSP`, `DECSP`, `INCBP`, `DECBP` | Increment or decrement an integer cell. |
| `DESTRUCT` | Remove part of a structure and compact the remaining cells. |
| `LOGAND`, `LOGOR`, `NOT` | Test integers and return 0 or 1. |
| `INCOR`, `EXCOR`, `BOOLAND`, `COMP`, `SHLEFT`, `SHRIGHT`, `USHRIGHT`, `MOD` | Operate on integers. |
| `ADD`, `SUB`, `MUL`, `DIV`, `NEG` | Support integers and floats. Integer addition, subtraction and multiplication wrap. |
| `EQUAL`, `NEQUAL` | Compare values, including objects, vectors, engine structures and struct cells. |
| `LT`, `GT`, `LEQ`, `GEQ` | Compare numbers or strings. |
| `ACTION` | Call a host command by ID and argument count. |

`ADD` also joins strings. Vectors support addition, subtraction,
multiplication by a float in either order and division by a float.

Invalid types and unsupported operations raise `VmError::Unsupported`.
Division or remainder by zero raises `VmError::DivideByZero`, which maps
to the native `VmDivideByZero` diagnostic.

Stack copy offsets are negative and four-byte aligned. `SAVEBP` saves the old
base pointer in an integer cell and points `bp` at it. `RESTOREBP` pops it.
Positive `MOVSP` adds zeroed integer cells. A negative delta removes cells.
The callee removes locals and parameters before `RET`, preserving the caller’s
return slot.

## Host calls and saved state

`ACTION` passes the script, command ID and argument count to the registered
handler. A missing handler raises `VmError::InvalidCommand`. A handler can
edit the stack or call `VmScript::abort()`. On return, the dispatcher clears
return frames and reports `VmStepOutcome::Aborted`.

`STORESTATE` saves the script label, program, target offset, base and stack
pointers and visible stack values. `Vm::run_situation` resumes that snapshot
in a fresh script.

## Debugging and direct calls

Use `VmScript::attach_ndb` for function ranges and line mappings. It converts
file offsets to code offsets. Ordinary execution needs no NDB.

- `VmTraceHook` reports registers, byte offset and instruction before execution.
- `step_over` stops after a call. `step_out` stops when the current function returns.
- `run_until_offset`, `run_until_function` and `run_until_line` stop at a target.
- `VmRunOptions::max_instructions` caps execution. Exhausting the budget raises
  `VmError::InstructionLimitExceeded`.

With NDB attached, call a named function through `Vm::run_function_bytes` or
`VmScript::prepare_function_call`. The VM runs the loader to initialize globals
before entering the function. Arguments and results can include nested
`VmValue::Struct` values.
