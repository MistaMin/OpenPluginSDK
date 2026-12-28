# SPDX-License-Identifier: MIT
# The native shells on Linux (GCC or Clang). native/CMakeLists.txt includes this before
# its own project() when the build machine is Linux and then stops, as it does for
# Windows (cmake/windows.cmake). Linux has one shell, VST3 (vst3/linux/vst3.cmake):
# CLAP and LV2 are the Rust library itself (scripts/build_plugin_linux.sh), and there is
# no Audio Unit or AAX on Linux.
#
#   cargo build --release --lib -p example-editor
#   cmake -S native -B build-shell -DCMAKE_BUILD_TYPE=Release \
#     -DOP_RUST_LIB="$PWD/target/release/libexample_editor.a" \
#     -DOP_VST3_SDK=/path/to/vst3sdk \
#     -DOP_PRODUCT="Example Gain" -DOP_VERSION=0.3.1 -DOP_MANUFACTURER=OpenGrid \
#     -DOP_TAIL=ON -DOP_EDITOR=ON
#   cmake --build build-shell -j 2
#   ctest --test-dir build-shell --output-on-failure
#
# With OP_EDITOR=OFF this builds the proofs too (the macOS proofs, through Linux stand-ins);
# libexample_role_tags.a and libexample_expression_synth.a next to OP_RUST_LIB add the
# channel order and expression proofs. With OP_EDITOR=ON it builds vst3_editor_proof, which
# needs an X display and libxcb.
#
# The module exports only the VST3 entry points (a version script): the Rust library's
# op_shell_* and op_editor_* stay inside it, so two plug-ins built with this SDK in one
# host process never call into each other.
project(OpenPluginShell LANGUAGES C CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# The VST3 SDK's static libraries end up in a shared module.
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

set(OP_NATIVE_DIR "${CMAKE_CURRENT_SOURCE_DIR}")

set(OP_RUST_LIB "" CACHE FILEPATH "Rust static library exporting op_shell_*")
set(OP_VST3_SDK "" CACHE PATH "Existing VST3 SDK checkout")
set(OP_ARA_SDK "" CACHE PATH "Existing ARA SDK checkout: makes the VST3 an ARA 2 plug-in")
set(OP_PRODUCT "Plugin" CACHE STRING "Module file and display name")
set(OP_BUNDLE_ID "com.example.openplugin" CACHE STRING "Bundle identifier prefix (not used on Linux)")
set(OP_VERSION "0.1.0" CACHE STRING "Version")
set(OP_MANUFACTURER "OpenPlugin" CACHE STRING "Manufacturer display name")
set(OP_RUST_NATIVE_LIBS "gcc_s;util;rt;pthread;m;dl;c"
  CACHE STRING "System libraries the Rust static library needs (rustc --print native-static-libs)")
option(OP_BUILD_VST3 "Build the VST3 shell" ON)
option(OP_EDITOR "The plugin exports op_editor_* (include/op_editor.h, op_editor_x11.h); host its view" OFF)
option(OP_TAIL "The plugin exports op_shell_tail_seconds; report its tail to the host" OFF)
set(OP_TRIM_PATHS "" CACHE STRING "Path prefixes to cut from __FILE__ (a ;-list), for shipped builds")

if(NOT EXISTS "${OP_RUST_LIB}")
  message(FATAL_ERROR "OP_RUST_LIB must be the built static library (target/release/lib<name>.a)")
endif()
include("${CMAKE_CURRENT_LIST_DIR}/editor_check.cmake")

# Role Tags (examples/role_tags) for the channel order proof, found next to OP_RUST_LIB.
set(OP_ROLE_LIB "" CACHE FILEPATH "Rust static library of examples/role_tags, for the role proof")
# Expression Synth (examples/expression_synth) for the per-note expression proof, likewise.
set(OP_EXPRESSION_LIB "" CACHE FILEPATH "Rust static library of examples/expression_synth, for the expression proof")
get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
if(NOT OP_ROLE_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_role_tags.a")
  set(OP_ROLE_LIB "${OP_RUST_LIB_DIR}/libexample_role_tags.a")
endif()
if(NOT OP_EXPRESSION_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_expression_synth.a")
  set(OP_EXPRESSION_LIB "${OP_RUST_LIB_DIR}/libexample_expression_synth.a")
endif()
if(OP_ROLE_LIB AND EXISTS "${OP_ROLE_LIB}")
  set(OP_ROLE_PROOFS ON)
else()
  set(OP_ROLE_PROOFS OFF)
  message(STATUS "Role proof not built: no libexample_role_tags.a (cargo build --release --lib -p example-role-tags)")
endif()
# Session Data (examples/session_data) for the session data proof (ABI 12), likewise.
set(OP_SESSION_LIB "" CACHE FILEPATH "Rust static library of examples/session_data, for the session data proof")
if(NOT OP_SESSION_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_session_data.a")
  set(OP_SESSION_LIB "${OP_RUST_LIB_DIR}/libexample_session_data.a")
endif()
if(OP_SESSION_LIB AND EXISTS "${OP_SESSION_LIB}")
  set(OP_SESSION_PROOFS ON)
else()
  set(OP_SESSION_PROOFS OFF)
  message(STATUS "Session data proof not built: no libexample_session_data.a (cargo build --release --lib -p example-session-data)")
endif()
# Ported Echo (examples/foreign_state) for the foreign state proof (ABI 10), likewise.
set(OP_FOREIGN_LIB "" CACHE FILEPATH "Rust static library of examples/foreign_state, for the foreign state proof")
if(NOT OP_FOREIGN_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_foreign_state.a")
  set(OP_FOREIGN_LIB "${OP_RUST_LIB_DIR}/libexample_foreign_state.a")
endif()
if(OP_FOREIGN_LIB AND EXISTS "${OP_FOREIGN_LIB}")
  set(OP_FOREIGN_PROOFS ON)
else()
  set(OP_FOREIGN_PROOFS OFF)
  message(STATUS "Foreign state proof not built: no libexample_foreign_state.a (cargo build --release --lib -p example-foreign-state)")
endif()
if(OP_EXPRESSION_LIB AND EXISTS "${OP_EXPRESSION_LIB}")
  set(OP_EXPRESSION_PROOFS ON)
else()
  set(OP_EXPRESSION_PROOFS OFF)
  message(STATUS "Expression proof not built: no libexample_expression_synth.a (cargo build --release --lib -p example-expression-synth)")
endif()

# Drum Outs and Two Keys (examples/aux_outputs, examples/two_sidechains) for the buses proof
# (ABI 15), found next to OP_RUST_LIB.
set(OP_AUX_LIB "" CACHE FILEPATH "Rust static library of examples/aux_outputs, for the buses proof")
set(OP_KEYS_LIB "" CACHE FILEPATH "Rust static library of examples/two_sidechains, for the buses proof")
if(NOT OP_AUX_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_aux_outputs.a")
  set(OP_AUX_LIB "${OP_RUST_LIB_DIR}/libexample_aux_outputs.a")
endif()
if(NOT OP_KEYS_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_two_sidechains.a")
  set(OP_KEYS_LIB "${OP_RUST_LIB_DIR}/libexample_two_sidechains.a")
endif()
if(OP_AUX_LIB AND EXISTS "${OP_AUX_LIB}" AND OP_KEYS_LIB AND EXISTS "${OP_KEYS_LIB}")
  set(OP_BUSES_PROOFS ON)
else()
  set(OP_BUSES_PROOFS OFF)
  message(STATUS "Buses proof not built: no libexample_aux_outputs.a and libexample_two_sidechains.a (cargo build --release --lib -p example-aux-outputs -p example-two-sidechains)")
endif()

# Links the Rust library: OP_RUST_LIB, or the archive given as the second argument.
function(op_link_rust target_name)
  set(rust_lib "${OP_RUST_LIB}")
  if(ARGC GREATER 1)
    set(rust_lib "${ARGV1}")
  endif()
  target_link_libraries(${target_name} PRIVATE "${rust_lib}" ${OP_RUST_NATIVE_LIBS})
endfunction()

# No folder of the build machine in a shipped binary (an assert in an SDK header
# carries its path).
foreach(prefix IN LISTS OP_TRIM_PATHS)
  add_compile_options("-ffile-prefix-map=${prefix}/=")
endforeach()

enable_testing()

if(OP_BUILD_VST3)
  include("${OP_NATIVE_DIR}/vst3/linux/vst3.cmake")
endif()
