# SPDX-License-Identifier: MIT
# The native shells on Windows (MSVC). native/CMakeLists.txt includes this before its
# own project() when the build machine is Windows and then stops; nothing of the macOS
# configuration there is used (docs/PLATFORMS.md). This file holds what every Windows
# shell needs (the options, the Rust library and how to link it); each format has a
# file of its own next to its Windows sources (vst3/win/vst3.cmake, aax/win/aax.cmake).
# There is no Audio Unit on Windows.
#
# From the repository root, in PowerShell (the SDK stays outside this tree):
#
#   cargo build --release --lib -p example-editor -p example-role-tags -p example-expression-synth
#   cmake -S native -B build-shell -A x64 `
#     -DOP_RUST_LIB="$PWD\target\release\example_editor.lib" `
#     -DOP_VST3_SDK=C:\path\to\vst3sdk `
#     -DOP_AAX_SDK=C:\path\to\aax-sdk `
#     -DOP_PRODUCT="Example Gain" -DOP_BUNDLE_ID=com.opengrid.example `
#     "-DOP_VERSION=0.3.1" -DOP_MANUFACTURER=OpenGrid `
#     -DOP_TAIL=ON -DOP_EDITOR=OFF
#   cmake --build build-shell --config Release -j 2
#   ctest --test-dir build-shell -C Release --output-on-failure
#
# (PowerShell splits an unquoted -DOP_VERSION=0.3.1 at the first dot; quote it.)
# -DOP_BUILD_VST3=OFF or -DOP_BUILD_AAX=OFF leaves a format out, and its SDK is then
# not needed.
#
# The C and C++ runtime is linked statically (/MT), so no plug-in imports
# vcruntime140.dll or msvcp140.dll and none needs the Visual C++ Redistributable; the
# Universal CRT is part of Windows 10 and 11. The Rust library is `<name>.lib`, built
# for the MSVC target with +crt-static (.cargo/config.toml) against the release
# static runtime (Rust has no build against the debug one). So every configuration
# of the shells links the release static runtime too, Debug included: `--config
# Debug` gives unoptimized code with debug information and the SDKs' own checks,
# without the debug heap and the checked iterators of the debug runtime, and it
# links and runs with the same Rust library as Release. The bundles in the build folder are those
# of the configuration built last. OP_RUST_NATIVE_LIBS
# lists the system libraries the Rust library needs; take the list from
#   cargo rustc --release --lib -p <crate> --crate-type staticlib -- --print native-static-libs
# when a plugin needs more.
project(OpenPluginShell LANGUAGES C CXX RC)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT MSVC)
  message(FATAL_ERROR "The Windows shells are built with MSVC (Visual Studio or its Build Tools)")
endif()
# The release C runtime, linked statically (/MT), in every configuration: the Rust
# library brings the release static runtime (+crt-static), and one image cannot mix
# it with the debug one (/MTd). The VST3 and AAX SDK libraries get the same
# (vst3/win/vst3.cmake, aax/win/aax.cmake). scripts/windows/check_imports.ps1 fails
# on a binary that imports vcruntime*, msvcp* or concrt*.
set(OP_MSVC_RUNTIME "MultiThreaded")
set(CMAKE_MSVC_RUNTIME_LIBRARY "${OP_MSVC_RUNTIME}")
get_property(OP_MULTI_CONFIG GLOBAL PROPERTY GENERATOR_IS_MULTI_CONFIG)
if(NOT OP_MULTI_CONFIG AND NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

set(OP_NATIVE_DIR "${CMAKE_CURRENT_SOURCE_DIR}")

set(OP_RUST_LIB "" CACHE FILEPATH "Rust static library exporting op_shell_*")
set(OP_VST3_SDK "" CACHE PATH "Existing VST3 SDK checkout")
set(OP_ARA_SDK "" CACHE PATH "Existing ARA SDK checkout: makes the VST3 an ARA 2 plug-in")
set(OP_AAX_SDK "" CACHE PATH "Existing AAX SDK checkout")
set(OP_PRODUCT "Plugin" CACHE STRING "Module file and display name")
set(OP_BUNDLE_ID "com.example.openplugin" CACHE STRING "Bundle identifier prefix (not used on Windows)")
set(OP_VERSION "0.1.0" CACHE STRING "Version")
set(OP_MANUFACTURER "OpenPlugin" CACHE STRING "Manufacturer display name")
set(OP_RUST_NATIVE_LIBS "user32;gdi32;kernel32;ntdll;userenv;ws2_32;dbghelp;synchronization;bcrypt;advapi32;shell32;comdlg32;comctl32;oleaut32;uiautomationcore"
  CACHE STRING "System libraries the Rust static library needs (rustc --print native-static-libs)")
option(OP_BUILD_VST3 "Build the VST3 shell" ON)
option(OP_BUILD_AAX "Build the unsigned AAX shell" ON)
option(OP_EDITOR "The plugin exports op_editor_* (include/op_editor.h); host its view" OFF)
option(OP_TAIL "The plugin exports op_shell_tail_seconds; report its tail to the host" OFF)
option(OP_AAX_PAGES "Write an AAX page table into the bundle; needs four-character AAX IDs" OFF)
option(OP_AAX_AUDIOSUITE "Offer an audio effect in Pro Tools' AudioSuite menu too; the IDs are permanent once released" OFF)

if(NOT EXISTS "${OP_RUST_LIB}")
  message(FATAL_ERROR "OP_RUST_LIB must be the built static library (target\\release\\<name>.lib)")
endif()
include("${CMAKE_CURRENT_LIST_DIR}/editor_check.cmake")

# Role Tags (examples/role_tags) for the channel order proofs, found next to OP_RUST_LIB.
set(OP_ROLE_LIB "" CACHE FILEPATH "Rust static library of examples/role_tags, for the role proofs")
if(NOT OP_ROLE_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/example_role_tags.lib")
    set(OP_ROLE_LIB "${OP_RUST_LIB_DIR}/example_role_tags.lib")
  endif()
endif()
if(OP_ROLE_LIB AND EXISTS "${OP_ROLE_LIB}")
  set(OP_ROLE_PROOFS ON)
  message(STATUS "Role proofs over ${OP_ROLE_LIB}")
else()
  set(OP_ROLE_PROOFS OFF)
  message(STATUS "Role proofs not built: no example_role_tags.lib (cargo build --release --lib -p example-role-tags)")
endif()

# Drum Outs and Two Keys (examples/aux_outputs, examples/two_sidechains) for the buses proof
# (ABI 15), found next to OP_RUST_LIB.
set(OP_AUX_LIB "" CACHE FILEPATH "Rust static library of examples/aux_outputs, for the buses proof")
set(OP_KEYS_LIB "" CACHE FILEPATH "Rust static library of examples/two_sidechains, for the buses proof")
get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
if(NOT OP_AUX_LIB AND EXISTS "${OP_RUST_LIB_DIR}/example_aux_outputs.lib")
  set(OP_AUX_LIB "${OP_RUST_LIB_DIR}/example_aux_outputs.lib")
endif()
if(NOT OP_KEYS_LIB AND EXISTS "${OP_RUST_LIB_DIR}/example_two_sidechains.lib")
  set(OP_KEYS_LIB "${OP_RUST_LIB_DIR}/example_two_sidechains.lib")
endif()
if(OP_AUX_LIB AND EXISTS "${OP_AUX_LIB}" AND OP_KEYS_LIB AND EXISTS "${OP_KEYS_LIB}")
  set(OP_BUSES_PROOFS ON)
else()
  set(OP_BUSES_PROOFS OFF)
  message(STATUS "Buses proof not built: no example_aux_outputs.lib and example_two_sidechains.lib (cargo build --release --lib -p example-aux-outputs -p example-two-sidechains)")
endif()

# Session Data (examples/session_data) for the session data proofs (ABI 12), found
# next to OP_RUST_LIB.
set(OP_SESSION_LIB "" CACHE FILEPATH "Rust static library of examples/session_data, for the session data proofs")
if(NOT OP_SESSION_LIB AND EXISTS "${OP_RUST_LIB_DIR}/example_session_data.lib")
  set(OP_SESSION_LIB "${OP_RUST_LIB_DIR}/example_session_data.lib")
endif()
if(OP_SESSION_LIB AND EXISTS "${OP_SESSION_LIB}")
  set(OP_SESSION_PROOFS ON)
  message(STATUS "Session data proofs over ${OP_SESSION_LIB}")
else()
  set(OP_SESSION_PROOFS OFF)
  message(STATUS "Session data proofs not built: no example_session_data.lib (cargo build --release --lib -p example-session-data)")
endif()

# Ported Echo (examples/foreign_state) for the foreign state proofs (ABI 10), likewise.
set(OP_FOREIGN_LIB "" CACHE FILEPATH "Rust static library of examples/foreign_state, for the foreign state proofs")
if(NOT OP_FOREIGN_LIB AND EXISTS "${OP_RUST_LIB_DIR}/example_foreign_state.lib")
  set(OP_FOREIGN_LIB "${OP_RUST_LIB_DIR}/example_foreign_state.lib")
endif()
if(OP_FOREIGN_LIB AND EXISTS "${OP_FOREIGN_LIB}")
  set(OP_FOREIGN_PROOFS ON)
  message(STATUS "Foreign state proofs over ${OP_FOREIGN_LIB}")
else()
  set(OP_FOREIGN_PROOFS OFF)
  message(STATUS "Foreign state proofs not built: no example_foreign_state.lib (cargo build --release --lib -p example-foreign-state)")
endif()

# Expression Synth (examples/expression_synth) for the per-note expression proof,
# found next to OP_RUST_LIB.
set(OP_EXPRESSION_LIB "" CACHE FILEPATH "Rust static library of examples/expression_synth, for the expression proof")
if(NOT OP_EXPRESSION_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/example_expression_synth.lib")
    set(OP_EXPRESSION_LIB "${OP_RUST_LIB_DIR}/example_expression_synth.lib")
  endif()
endif()
if(OP_EXPRESSION_LIB AND EXISTS "${OP_EXPRESSION_LIB}")
  set(OP_EXPRESSION_PROOFS ON)
  message(STATUS "Expression proof over ${OP_EXPRESSION_LIB}")
else()
  set(OP_EXPRESSION_PROOFS OFF)
  message(STATUS "Expression proof not built: no example_expression_synth.lib (cargo build --release --lib -p example-expression-synth)")
endif()

# The four builds of Pinned (examples/pinned/builds) for the identity pinning proof,
# found next to OP_RUST_LIB (or in OP_IDENTITY_LIB_DIR).
set(OP_IDENTITY_LIB_DIR "" CACHE PATH "Folder with the static libraries of examples/pinned/builds, for the identity proofs")
if(NOT OP_IDENTITY_LIB_DIR)
  get_filename_component(OP_IDENTITY_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
endif()
set(OP_IDENTITY_PROOFS ON)
foreach(build a b plain_a plain_b)
  set(OP_IDENTITY_LIB_${build} "${OP_IDENTITY_LIB_DIR}/example_pinned_${build}.lib")
  if(NOT EXISTS "${OP_IDENTITY_LIB_${build}}")
    set(OP_IDENTITY_PROOFS OFF)
  endif()
endforeach()
if(OP_IDENTITY_PROOFS)
  message(STATUS "Identity proofs over ${OP_IDENTITY_LIB_DIR}/example_pinned_{a,b,plain_a,plain_b}.lib")
else()
  message(STATUS "Identity proofs not built: no example_pinned_*.lib (cargo build --release --lib -p example-pinned-a -p example-pinned-b -p example-pinned-plain-a -p example-pinned-plain-b)")
endif()

# Links the Rust library: OP_RUST_LIB, or the library given as the second argument.
function(op_link_rust target_name)
  set(rust_lib "${OP_RUST_LIB}")
  if(ARGC GREATER 1)
    set(rust_lib "${ARGV1}")
  endif()
  target_link_libraries(${target_name} PRIVATE "${rust_lib}" ${OP_RUST_NATIVE_LIBS})
endfunction()

# The version resource of a plug-in binary (native/win/version.rc.in): the product,
# OP_VERSION and OP_MANUFACTURER, with `description` as the file description and
# `file_name` as the original file name.
function(op_version_resource target_name product description file_name)
  set(numbers 0 0 0)
  if(OP_VERSION MATCHES "^([0-9]+)\\.([0-9]+)\\.([0-9]+)")
    set(numbers ${CMAKE_MATCH_1} ${CMAKE_MATCH_2} ${CMAKE_MATCH_3})
  elseif(OP_VERSION MATCHES "^([0-9]+)\\.([0-9]+)")
    set(numbers ${CMAKE_MATCH_1} ${CMAKE_MATCH_2} 0)
  elseif(OP_VERSION MATCHES "^([0-9]+)")
    set(numbers ${CMAKE_MATCH_1} 0 0)
  endif()
  list(JOIN numbers "," OP_RC_VERSION_COMMAS)
  set(OP_RC_VERSION_COMMAS "${OP_RC_VERSION_COMMAS},0")
  # A resource string: a quote is doubled, a backslash escaped.
  foreach(pair IN ITEMS "OP_RC_VERSION|${OP_VERSION}" "OP_RC_COMPANY|${OP_MANUFACTURER}" "OP_RC_PRODUCT|${product}"
      "OP_RC_DESCRIPTION|${description}" "OP_RC_FILE|${file_name}")
    string(FIND "${pair}" "|" bar)
    string(SUBSTRING "${pair}" 0 ${bar} name)
    math(EXPR after "${bar} + 1")
    string(SUBSTRING "${pair}" ${after} -1 text)
    string(REPLACE "\\" "\\\\" text "${text}")
    string(REPLACE "\"" "\"\"" text "${text}")
    set(${name} "${text}")
  endforeach()
  set(rc "${CMAKE_BINARY_DIR}/version/${target_name}.rc")
  configure_file("${OP_NATIVE_DIR}/win/version.rc.in" "${rc}" @ONLY)
  target_sources(${target_name} PRIVATE "${rc}")
endfunction()

# Folders taken off the front of __FILE__ in the C++ code (an assert in an SDK header
# carries its path), so a shipped binary names no folder of the build machine.
# scripts/windows/build_plugin.ps1 gives the home, SDK and build folders.
set(OP_TRIM_PATHS "" CACHE STRING "Path prefixes to cut from __FILE__ (a ;-list), for shipped builds")
foreach(prefix IN LISTS OP_TRIM_PATHS)
  file(TO_NATIVE_PATH "${prefix}" prefix)
  add_compile_options("/d1trimfile:${prefix}\\")
endforeach()

enable_testing()

if(OP_BUILD_VST3)
  include("${OP_NATIVE_DIR}/vst3/win/vst3.cmake")
endif()
if(OP_BUILD_AAX)
  include("${OP_NATIVE_DIR}/aax/win/aax.cmake")
endif()
