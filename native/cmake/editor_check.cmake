# SPDX-License-Identifier: MIT
# Included by every platform's configuration, after its options. OP_EDITOR over a plugin
# without an editor used to stop at the linker, with one unresolved op_editor_* symbol
# after another. The archive names every function it exports, so the answer is known here.
if(OP_EDITOR)
  file(STRINGS "${OP_RUST_LIB}" OP_EDITOR_EXPORT REGEX "op_editor_create" LIMIT_COUNT 1)
  if(NOT OP_EDITOR_EXPORT)
    # The leading space keeps CMake from wrapping the line.
    message(FATAL_ERROR " The plugin has no editor to host: write export_shell!(YourPlugin, editor = make_editor), or build without the editor option (-Editor, --editor, OP_EDITOR).")
  endif()
endif()
