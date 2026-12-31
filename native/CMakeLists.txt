# SPDX-License-Identifier: MIT
# Thin VST3, Audio Unit, and AAX shells over a Rust staticlib that exports op_shell_*.
# Does not sign, install, or copy an SDK into this tree.
#
# The proofs load the SDK example (examples/editor, "Example Gain"). Build and
# run them from the repository root; the SDK checkouts stay outside this tree:
#
#   CARGO_BUILD_JOBS=2 cargo build --release --lib -p example-editor -p example-role-tags
#   cmake -S native -B build-shell -DCMAKE_BUILD_TYPE=Release \
#     -DOP_RUST_LIB="$PWD/target/release/libexample_editor.a" \
#     -DOP_VST3_SDK=/path/to/vst3sdk \
#     -DOP_AU_SDK=/path/to/AudioUnitSDK \
#     -DOP_AAX_SDK=/path/to/aax-sdk \
#     -DOP_PRODUCT="Example Gain" -DOP_BUNDLE_ID=com.opengrid.example \
#     -DOP_VERSION=0.3.1 -DOP_MANUFACTURER=OpenGrid \
#     -DOP_AU_SUBTYPE=ExGn -DOP_AU_MANUFACTURER=OpGd \
#     -DOP_TAIL=ON -DOP_EDITOR=OFF
#   cmake --build build-shell -j 2
#   ctest --test-dir build-shell --output-on-failure
#
# OP_TAIL=ON is what makes vst3_proof and au_proof exercise the tail report.
# The channel order proofs (vst3_roles_proof, au_roles_proof, aax_roles_proof) load
# Role Tags (examples/role_tags) instead; without its library they are not built.
# The per-note expression proofs (vst3_expression_proof, au_mpe_proof) load Expression Synth
# (examples/expression_synth): cargo build --release --lib -p example-expression-synth.
# The identity pinning proofs (vst3_identity_proof, au_identity_proof, aax_identity_proof)
# load the four builds of Pinned (examples/pinned/builds): cargo build --release --lib
# -p example-pinned-a -p example-pinned-b -p example-pinned-plain-a -p example-pinned-plain-b.
cmake_minimum_required(VERSION 3.20)
# Windows has its own configuration, in its own files (docs/PLATFORMS.md): MSVC has no
# Objective-C++, and nothing below this block is used there.
if(CMAKE_HOST_WIN32)
  include("${CMAKE_CURRENT_LIST_DIR}/cmake/windows.cmake")
  return()
endif()
# Linux too (VST3 only; CLAP and LV2 are the Rust library itself).
if(CMAKE_HOST_SYSTEM_NAME STREQUAL "Linux")
  include("${CMAKE_CURRENT_LIST_DIR}/cmake/linux.cmake")
  return()
endif()
project(OpenPluginShell LANGUAGES C CXX OBJCXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

set(OP_RUST_LIB "" CACHE FILEPATH "Rust static library exporting op_shell_*")
set(OP_VST3_SDK "" CACHE PATH "Existing VST3 SDK checkout")
set(OP_AU_SDK "" CACHE PATH "Existing AudioUnitSDK checkout")
set(OP_AAX_SDK "" CACHE PATH "Existing AAX SDK checkout")
set(OP_ARA_SDK "" CACHE PATH "Existing ARA SDK checkout: makes the VST3 an ARA 2 plug-in")
set(OP_PRODUCT "Plugin" CACHE STRING "Bundle executable and display name")
set(OP_BUNDLE_ID "com.example.openplugin" CACHE STRING "Bundle identifier prefix")
set(OP_VERSION "0.1.0" CACHE STRING "Bundle version")
# The Audio Unit's component version, the number hosts such as Logic compare: X.Y.Z as 0xXXYYZZ
# (anything after the numbers, such as "-beta", is not part of it).
set(OP_AU_VERSION "" CACHE STRING "Audio Unit component version, an integer; empty derives it from OP_VERSION")
string(REGEX MATCHALL "[0-9]+" OP_VERSION_PARTS "${OP_VERSION}")
list(APPEND OP_VERSION_PARTS 0 0 0)
list(GET OP_VERSION_PARTS 0 OP_VERSION_MAJOR)
list(GET OP_VERSION_PARTS 1 OP_VERSION_MINOR)
list(GET OP_VERSION_PARTS 2 OP_VERSION_PATCH)
if(OP_AU_VERSION STREQUAL "")
    math(EXPR OP_AU_VERSION "(${OP_VERSION_MAJOR} << 16) | (${OP_VERSION_MINOR} << 8) | ${OP_VERSION_PATCH}")
endif()
set(OP_MANUFACTURER "OpenPlugin" CACHE STRING "Audio Unit manufacturer display name")
set(OP_AU_SUBTYPE "OPSh" CACHE STRING "Audio Unit subtype, four characters")
set(OP_AU_MANUFACTURER "OPSh" CACHE STRING "Audio Unit manufacturer code, four characters")
option(OP_BUILD_VST3 "Build the VST3 shell" ON)
option(OP_BUILD_AU "Build the Audio Unit shell" ON)
option(OP_BUILD_AAX "Build the unsigned AAX shell" ON)
option(OP_EDITOR "The plugin exports op_editor_* (include/op_editor.h); host its view" OFF)
option(OP_TAIL "The plugin exports op_shell_tail_seconds; report its tail to the host" OFF)
option(OP_AAX_PAGES "Write an AAX page table into the bundle; needs four-character AAX IDs" OFF)
option(OP_AAX_AUDIOSUITE "Offer an audio effect in Pro Tools' AudioSuite menu too; the IDs are permanent once released" OFF)
if(OP_TAIL)
  add_compile_definitions(OP_HAS_TAIL=1)
else()
  add_compile_definitions(OP_HAS_TAIL=0)
endif()
if(OP_EDITOR)
  add_compile_definitions(OP_HAS_EDITOR=1)
  # The shells use the size range and resize calls of op_editor.h.
  add_compile_definitions(OP_EDITOR_RESIZE=1)
  # Objective-C class names are global in the host process.
  string(MAKE_C_IDENTIFIER "${OP_PRODUCT}_${OP_VERSION}" OP_CLASS_SUFFIX)
else()
  add_compile_definitions(OP_HAS_EDITOR=0)
endif()

if(NOT EXISTS "${OP_RUST_LIB}")
  message(FATAL_ERROR "OP_RUST_LIB must be the built static library")
endif()
include("${CMAKE_CURRENT_LIST_DIR}/cmake/editor_check.cmake")

# The channel order proof (0.6 task 8) links Role Tags (examples/role_tags) in place of
# the example: build it with `cargo build --release --lib -p example-role-tags`. When
# OP_ROLE_LIB is not given, libexample_role_tags.a next to OP_RUST_LIB is used if it
# is there; without it the role proofs are not built (and say so).
set(OP_ROLE_LIB "" CACHE FILEPATH "Rust static library of examples/role_tags, for the role proofs")
if(NOT OP_ROLE_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/libexample_role_tags.a")
    set(OP_ROLE_LIB "${OP_RUST_LIB_DIR}/libexample_role_tags.a")
  endif()
endif()
if(OP_ROLE_LIB AND EXISTS "${OP_ROLE_LIB}")
  set(OP_ROLE_PROOFS ON)
  message(STATUS "Role proofs over ${OP_ROLE_LIB}")
else()
  set(OP_ROLE_PROOFS OFF)
  message(STATUS "Role proofs not built: no libexample_role_tags.a (cargo build --release --lib -p example-role-tags)")
endif()

# The several-buses proof (road map 1.2, ABI 15) links Drum Outs (examples/aux_outputs) and Two
# Keys (examples/two_sidechains): build them with `cargo build --release --lib -p
# example-aux-outputs -p example-two-sidechains`. As for the role proofs, the two archives next
# to OP_RUST_LIB are used when OP_AUX_LIB and OP_KEYS_LIB are not given; without them the proof
# is not built (and says so).
set(OP_AUX_LIB "" CACHE FILEPATH "Rust static library of examples/aux_outputs, for the buses proof")
set(OP_KEYS_LIB "" CACHE FILEPATH "Rust static library of examples/two_sidechains, for the buses proof")
get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
if(NOT OP_AUX_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_aux_outputs.a")
  set(OP_AUX_LIB "${OP_RUST_LIB_DIR}/libexample_aux_outputs.a")
endif()
if(NOT OP_KEYS_LIB AND EXISTS "${OP_RUST_LIB_DIR}/libexample_two_sidechains.a")
  set(OP_KEYS_LIB "${OP_RUST_LIB_DIR}/libexample_two_sidechains.a")
endif()
if(OP_AUX_LIB AND EXISTS "${OP_AUX_LIB}" AND OP_KEYS_LIB AND EXISTS "${OP_KEYS_LIB}")
  set(OP_BUSES_PROOFS ON)
  message(STATUS "Buses proof over ${OP_AUX_LIB} and ${OP_KEYS_LIB}")
else()
  set(OP_BUSES_PROOFS OFF)
  message(STATUS "Buses proof not built: no libexample_aux_outputs.a and libexample_two_sidechains.a (cargo build --release --lib -p example-aux-outputs -p example-two-sidechains)")
endif()

# The session data proofs (ABI 12) link examples/session_data: build it with `cargo build --release
# --lib -p example-session-data`. As for the role proofs, libexample_session_data.a next to
# OP_RUST_LIB is used when OP_SESSION_LIB is not given; without it the proofs are not built (and
# say so).
set(OP_SESSION_LIB "" CACHE FILEPATH "Rust static library of examples/session_data, for the session data proofs")
if(NOT OP_SESSION_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/libexample_session_data.a")
    set(OP_SESSION_LIB "${OP_RUST_LIB_DIR}/libexample_session_data.a")
  endif()
endif()
if(OP_SESSION_LIB AND EXISTS "${OP_SESSION_LIB}")
  set(OP_SESSION_PROOFS ON)
  message(STATUS "Session data proofs over ${OP_SESSION_LIB}")
else()
  set(OP_SESSION_PROOFS OFF)
  message(STATUS "Session data proofs not built: no libexample_session_data.a (cargo build --release --lib -p example-session-data)")
endif()

# The foreign state proofs (ABI 10, road map 1.1 task 2) link examples/foreign_state: build it with
# `cargo build --release --lib -p example-foreign-state`. As for the role proofs,
# libexample_foreign_state.a next to OP_RUST_LIB is used when OP_FOREIGN_LIB is not given; without
# it the proofs are not built.
set(OP_FOREIGN_LIB "" CACHE FILEPATH "Rust static library of examples/foreign_state, for the foreign state proofs")
if(NOT OP_FOREIGN_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/libexample_foreign_state.a")
    set(OP_FOREIGN_LIB "${OP_RUST_LIB_DIR}/libexample_foreign_state.a")
  endif()
endif()
if(OP_FOREIGN_LIB AND EXISTS "${OP_FOREIGN_LIB}")
  set(OP_FOREIGN_PROOFS ON)
  message(STATUS "Foreign state proofs over ${OP_FOREIGN_LIB}")
else()
  set(OP_FOREIGN_PROOFS OFF)
  message(STATUS "Foreign state proofs not built: no libexample_foreign_state.a (cargo build --release --lib -p example-foreign-state)")
endif()

# The per-note expression proof (0.7 task 4) links Expression Synth
# (examples/expression_synth): build it with `cargo build --release --lib -p
# example-expression-synth`. As for the role proofs, libexample_expression_synth.a
# next to OP_RUST_LIB is used when OP_EXPRESSION_LIB is not given; without it the
# proof is not built (and says so).
set(OP_EXPRESSION_LIB "" CACHE FILEPATH "Rust static library of examples/expression_synth, for the expression proof")
if(NOT OP_EXPRESSION_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  if(EXISTS "${OP_RUST_LIB_DIR}/libexample_expression_synth.a")
    set(OP_EXPRESSION_LIB "${OP_RUST_LIB_DIR}/libexample_expression_synth.a")
  endif()
endif()
if(OP_EXPRESSION_LIB AND EXISTS "${OP_EXPRESSION_LIB}")
  set(OP_EXPRESSION_PROOFS ON)
  message(STATUS "Expression proof over ${OP_EXPRESSION_LIB}")
else()
  set(OP_EXPRESSION_PROOFS OFF)
  message(STATUS "Expression proof not built: no libexample_expression_synth.a (cargo build --release --lib -p example-expression-synth)")
endif()

# The identity pinning proofs (porting toolkit task 2) link the four builds of Pinned
# (examples/pinned/builds): cargo build --release --lib -p example-pinned-a
# -p example-pinned-b -p example-pinned-plain-a -p example-pinned-plain-b. They are
# looked for next to OP_RUST_LIB (or in OP_IDENTITY_LIB_DIR); without all four the
# proofs are not built (and say so).
set(OP_IDENTITY_LIB_DIR "" CACHE PATH "Folder with the static libraries of examples/pinned/builds, for the identity proofs")
if(NOT OP_IDENTITY_LIB_DIR)
  get_filename_component(OP_IDENTITY_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
endif()
set(OP_IDENTITY_PROOFS ON)
foreach(build a b plain_a plain_b)
  set(OP_IDENTITY_LIB_${build} "${OP_IDENTITY_LIB_DIR}/libexample_pinned_${build}.a")
  if(NOT EXISTS "${OP_IDENTITY_LIB_${build}}")
    set(OP_IDENTITY_PROOFS OFF)
  endif()
endforeach()
if(OP_IDENTITY_PROOFS)
  message(STATUS "Identity proofs over ${OP_IDENTITY_LIB_DIR}/libexample_pinned_{a,b,plain_a,plain_b}.a")
else()
  message(STATUS "Identity proofs not built: no libexample_pinned_*.a (cargo build --release --lib -p example-pinned-a -p example-pinned-b -p example-pinned-plain-a -p example-pinned-plain-b)")
endif()

# Links the Rust library: OP_RUST_LIB, or the archive given as the second argument.
function(op_link_rust target_name)
  set(rust_lib "${OP_RUST_LIB}")
  if(ARGC GREATER 1)
    set(rust_lib "${ARGV1}")
  endif()
  target_link_libraries(${target_name} PRIVATE
    "${rust_lib}"
    "-framework CoreFoundation"
    "-framework Foundation"
    "-framework Security"
    "-framework SystemConfiguration"
    "-liconv")
  # A static library does not carry its framework links. The example always
  # exports the editor ABI, so the archive references AppKit, CoreGraphics and
  # libobjc even when the shell is built with -DOP_EDITOR=OFF. OP_EDITOR only
  # decides whether the shell hosts the view; name the frameworks for every
  # target that links the archive, proofs included.
  target_link_libraries(${target_name} PRIVATE
    "-framework AppKit"
    "-framework CoreGraphics"
    "-lobjc")
endfunction()

# macOS: a shell bundle exports only the entry points its host looks up, as linux/exports.map
# does, and the linker drops what nothing reaches (-dead_strip). Without the list every symbol
# of the Rust archive is exported, so nothing counts as unused and data a plugin never uses
# ships in the bundle: the bundled fonts of GoodLookin DRI added 3 MB per architecture to each
# shell. Objective-C classes need no export (the runtime finds them by name).
function(op_macos_exports target_name)
  if(NOT APPLE)
    return()
  endif()
  set(names ${ARGN})
  list(TRANSFORM names PREPEND "_")
  string(JOIN "\n" body ${names})
  set(list_file "${CMAKE_BINARY_DIR}/${target_name}-exports.txt")
  file(WRITE "${list_file}" "${body}\n")
  target_link_options(${target_name} PRIVATE "LINKER:-exported_symbols_list,${list_file}" "LINKER:-dead_strip")
endfunction()

enable_testing()

# ARA 2 for the CLAP entry: a library the .clap bundle carries and loads (ara/ara_c.cpp).
if(OP_ARA_SDK)
  if(NOT EXISTS "${OP_ARA_SDK}/ARA_Library/PlugIn/ARAPlug.cpp")
    message(FATAL_ERROR "OP_ARA_SDK must point at an ARA SDK checkout (ARA_API, ARA_Library)")
  endif()
  add_library(OpenPluginARA SHARED
    ara/ara_c.cpp
    ara/ara_glue.cpp
    "${OP_ARA_SDK}/ARA_Library/PlugIn/ARAPlug.cpp"
    "${OP_ARA_SDK}/ARA_Library/Dispatch/ARAPlugInDispatch.cpp"
    "${OP_ARA_SDK}/ARA_Library/Utilities/ARAChannelFormat.cpp"
    "${OP_ARA_SDK}/ARA_Library/Utilities/ARAPitchInterpretation.cpp"
    "${OP_ARA_SDK}/ARA_Library/Debug/ARADebug.c")
  target_include_directories(OpenPluginARA PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_ARA_SDK}")
  target_compile_definitions(OpenPluginARA PRIVATE OP_HAS_ARA=1 ARA_VALIDATE_API_CALLS=0)
  target_compile_features(OpenPluginARA PRIVATE cxx_std_17)
  set_target_properties(OpenPluginARA PROPERTIES CXX_VISIBILITY_PRESET hidden C_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON
    OUTPUT_NAME OpenPluginARA)
endif()

if(OP_BUILD_VST3)
  if(NOT EXISTS "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    message(FATAL_ERROR "OP_VST3_SDK must point at a VST3 SDK checkout")
  endif()
  set(SMTG_ENABLE_VST3_PLUGIN_EXAMPLES OFF CACHE BOOL "" FORCE)
  set(SMTG_ENABLE_VST3_HOSTING_EXAMPLES OFF CACHE BOOL "" FORCE)
  set(SMTG_ENABLE_VSTGUI_SUPPORT OFF CACHE BOOL "" FORCE)
  set(SMTG_ADD_VST3_UTILITIES OFF CACHE BOOL "" FORCE)
  set(SMTG_CREATE_PLUGIN_LINK OFF CACHE BOOL "" FORCE)
  set(SMTG_RUN_VST_VALIDATOR OFF CACHE BOOL "" FORCE)
  set(SMTG_CREATE_MODULE_INFO OFF CACHE BOOL "" FORCE)
  set(SMTG_DISABLE_CODE_SIGNING ON CACHE BOOL "" FORCE)
  add_subdirectory("${OP_VST3_SDK}" vst3-sdk EXCLUDE_FROM_ALL)
  configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-Info.plist" @ONLY)
  add_library(OpenPluginVST3 MODULE
    vst3/OpenPluginVST3.cpp
    "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
  target_include_directories(OpenPluginVST3 PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  set_target_properties(OpenPluginVST3 PROPERTIES
    OUTPUT_NAME "${OP_PRODUCT}"
    BUNDLE TRUE
    BUNDLE_EXTENSION vst3
    PREFIX ""
    MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-Info.plist")
  target_link_libraries(OpenPluginVST3 PRIVATE sdk)
  op_link_rust(OpenPluginVST3)
  # The module entry points, and what a proof asks of a stand-in plugin (op_stub_*).
  op_macos_exports(OpenPluginVST3 GetPluginFactory bundleEntry bundleExit "op_stub_*")
  # ARA 2: with an ARA SDK checkout, the VST3 is an ARA plug-in (vst3/ara_glue.h) and the
  # plugin exports op_ara_analyze. The ARA Library (Apache 2.0) is compiled in; its licence
  # and notice go into the bundle.
  if(OP_ARA_SDK)
    if(NOT EXISTS "${OP_ARA_SDK}/ARA_Library/PlugIn/ARAPlug.cpp")
      message(FATAL_ERROR "OP_ARA_SDK must point at an ARA SDK checkout (ARA_API, ARA_Library)")
    endif()
    target_sources(OpenPluginVST3 PRIVATE
      ara/ara_glue.cpp
      "${OP_ARA_SDK}/ARA_Library/PlugIn/ARAPlug.cpp"
      "${OP_ARA_SDK}/ARA_Library/Dispatch/ARAPlugInDispatch.cpp"
      "${OP_ARA_SDK}/ARA_Library/Utilities/ARAChannelFormat.cpp"
      "${OP_ARA_SDK}/ARA_Library/Utilities/ARAPitchInterpretation.cpp"
      "${OP_ARA_SDK}/ARA_Library/Debug/ARADebug.c")
    target_include_directories(OpenPluginVST3 PRIVATE "${OP_ARA_SDK}")
    target_compile_definitions(OpenPluginVST3 PRIVATE OP_HAS_ARA=1 OP_ARA_VST3=1 ARA_VALIDATE_API_CALLS=0)
    add_custom_command(TARGET OpenPluginVST3 POST_BUILD
      COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/Resources"
      COMMAND ${CMAKE_COMMAND} -E copy "${OP_ARA_SDK}/ARA_Library/LICENSE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/Resources/ARA-SDK-LICENSE.txt"
      COMMAND ${CMAKE_COMMAND} -E copy "${OP_ARA_SDK}/NOTICE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/Resources/ARA-SDK-NOTICE.txt")
  endif()
  add_custom_command(TARGET OpenPluginVST3 POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/Resources"
    COMMAND ${CMAKE_COMMAND} -E copy "${OP_VST3_SDK}/LICENSE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/Resources/VST3-SDK-LICENSE.txt"
    COMMAND ${CMAKE_COMMAND} -E copy "${CMAKE_CURRENT_SOURCE_DIR}/vst3/PkgInfo" "$<TARGET_BUNDLE_DIR:OpenPluginVST3>/Contents/PkgInfo"
    # The copies above change the bundle after the linker signed it; sign it
    # again (ad hoc) so codesign, auval and hosts accept it.
    COMMAND codesign --force --sign - "$<TARGET_BUNDLE_DIR:OpenPluginVST3>")
  add_executable(VST3Proof vst3/host.cpp
    "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp"
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
  target_include_directories(VST3Proof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(VST3Proof PRIVATE sdk "-framework CoreFoundation")
  op_link_rust(VST3Proof)
  add_dependencies(VST3Proof OpenPluginVST3)
  add_test(NAME vst3_proof COMMAND VST3Proof "$<TARGET_BUNDLE_DIR:OpenPluginVST3>")
  # process() must not allocate: counted through operator new and libmalloc's malloc_logger hook.
  # Needs no plugin ABI of its own; it reads the effect class from the bundle.
  add_executable(VST3NoAllocProof vst3/noalloc.cpp
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
  target_include_directories(VST3NoAllocProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(VST3NoAllocProof PRIVATE sdk "-framework CoreFoundation")
  add_dependencies(VST3NoAllocProof OpenPluginVST3)
  add_test(NAME vst3_noalloc_proof COMMAND VST3NoAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3>")
  # A host that calls setActive from two threads at once while a third processes (REAPER, setting
  # up a hidden ARA instance): the shell destroys no engine twice and runs no block on a dying one.
  add_executable(VST3LifeProof vst3/lifecycle.cpp
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp"
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
    "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp"
    "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp")
  target_include_directories(VST3LifeProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(VST3LifeProof PRIVATE sdk "-framework CoreFoundation")
  add_dependencies(VST3LifeProof OpenPluginVST3)
  # The change timer's own rules with stand-ins (no plugin loaded); built on Windows and Linux too.
  add_executable(VST3TimerProof vst3/changes_timer_proof.cpp)
  target_include_directories(VST3TimerProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(VST3TimerProof PRIVATE sdk)
  foreach(mode timer timerthreads teardown)
    add_test(NAME vst3_lifecycle_${mode}_proof COMMAND VST3TimerProof ${mode})
  endforeach()
  add_test(NAME vst3_lifecycle_proof COMMAND VST3LifeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3>" 200)
  foreach(mode reenter hold flush offline bridge notice retry last)
    add_test(NAME vst3_lifecycle_${mode}_proof COMMAND VST3LifeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3>" ${mode})
  endforeach()
  if(NOT OP_EDITOR)
    # The same shell over a stub ABI that reports 37 samples of latency, because
    # the SDK examples report none and cannot show the bypass delay. The stub
    # does not export the editor ABI, so this is built without OP_EDITOR only.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "Latency Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-latency-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3Latency MODULE
      vst3/OpenPluginVST3.cpp
      vst3/latency_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3Latency PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    set_target_properties(OpenPluginVST3Latency PROPERTIES
      OUTPUT_NAME "Latency Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-latency-Info.plist")
    target_link_libraries(OpenPluginVST3Latency PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3BypassLatencyProof vst3/bypass_latency.cpp
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
    target_include_directories(VST3BypassLatencyProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(VST3BypassLatencyProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3BypassLatencyProof OpenPluginVST3Latency)
    # A block's own latency query sees the engine it runs on while another thread withdraws it.
    add_test(NAME vst3_lifecycle_latency_proof COMMAND VST3LifeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>" latency)
    # The engine a notice names lives until a later notice replaced it (the stub tells which live).
    add_test(NAME vst3_lifecycle_pin_proof COMMAND VST3LifeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>" pin)
    # What a flush could not bury after its notice goes on the next tick.
    add_test(NAME vst3_lifecycle_strand_proof COMMAND VST3LifeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>" strand)
    add_test(NAME vst3_bypass_latency_proof COMMAND VST3BypassLatencyProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>")
    # Render start: a level that smooths towards the value the host sets (smooth_stub.cpp). The
    # first block of a render must be the one a fresh instance gives, however the value arrives.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "Smooth Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-smooth-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3Smooth MODULE
      vst3/OpenPluginVST3.cpp
      vst3/smooth_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3Smooth PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    set_target_properties(OpenPluginVST3Smooth PROPERTIES
      OUTPUT_NAME "Smooth Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-smooth-Info.plist")
    target_link_libraries(OpenPluginVST3Smooth PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3RenderStartProof vst3/render_start_host.cpp
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
    target_include_directories(VST3RenderStartProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(VST3RenderStartProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3RenderStartProof OpenPluginVST3Smooth)
    add_test(NAME vst3_render_start_proof COMMAND VST3RenderStartProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Smooth>")
    # 64-bit audio (ABI 15): the same stub built to take doubles, so kSample64 is offered, and
    # a sample that float cannot hold comes back bit-equal, also through the bypass delay.
    set(OP_PRODUCT "F64 Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-f64-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3F64 MODULE
      vst3/OpenPluginVST3.cpp
      vst3/latency_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_compile_definitions(OpenPluginVST3F64 PRIVATE OP_STUB_F64=1)
    target_include_directories(OpenPluginVST3F64 PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    set_target_properties(OpenPluginVST3F64 PROPERTIES
      OUTPUT_NAME "F64 Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-f64-Info.plist")
    target_link_libraries(OpenPluginVST3F64 PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3F64Proof vst3/f64_host.cpp
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
    target_include_directories(VST3F64Proof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(VST3F64Proof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3F64Proof OpenPluginVST3F64)
    add_test(NAME vst3_f64_proof COMMAND VST3F64Proof "$<TARGET_BUNDLE_DIR:OpenPluginVST3F64>")
    # No allocation in process on doubles either (the proof runs its steps again for kSample64).
    add_dependencies(VST3NoAllocProof OpenPluginVST3F64)
    add_test(NAME vst3_noalloc_f64_proof COMMAND VST3NoAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3F64>" f64)
    add_executable(VST3BlockSizeProof vst3/block_size.cpp)
    target_include_directories(VST3BlockSizeProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(VST3BlockSizeProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3BlockSizeProof OpenPluginVST3Latency)
    add_test(NAME vst3_block_size_proof COMMAND VST3BlockSizeProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>")
    add_dependencies(VST3NoAllocProof OpenPluginVST3Latency)
    add_test(NAME vst3_noalloc_latency_proof COMMAND VST3NoAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Latency>")
    # The same shell over a stub plugin that has a chunk of its own, for the
    # state proof: the example has none, so it cannot show the chunk travel.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "State Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-state-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3State MODULE
      vst3/OpenPluginVST3.cpp
      vst3/state_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3State PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    set_target_properties(OpenPluginVST3State PROPERTIES
      OUTPUT_NAME "State Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-state-Info.plist")
    target_link_libraries(OpenPluginVST3State PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3StateProof vst3/state.cpp
      "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp")
    target_include_directories(VST3StateProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    target_link_libraries(VST3StateProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3StateProof OpenPluginVST3State)
    add_test(NAME vst3_state_proof COMMAND VST3StateProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3State>")
    # The host's track (Vst::ChannelContext::IInfoListener): the same shell over a stub plugin that
    # records op_shell_set_track_info, because the example keeps no track to read back.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "Track Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-track-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3Track MODULE
      vst3/OpenPluginVST3.cpp
      vst3/track_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3Track PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    set_target_properties(OpenPluginVST3Track PROPERTIES
      OUTPUT_NAME "Track Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-track-Info.plist")
    target_link_libraries(OpenPluginVST3Track PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3TrackProof vst3/track.cpp
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp")
    target_include_directories(VST3TrackProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    target_link_libraries(VST3TrackProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3TrackProof OpenPluginVST3Track)
    add_test(NAME vst3_track_proof COMMAND VST3TrackProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Track>")
    # Telling the host about changes (shell ABI 6): the same shell over a stub whose latency follows
    # its parameter (vst3/changes_stub.cpp), with a host that records restartComponent.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "Changes Stub")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-changes-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3Changes MODULE
      vst3/OpenPluginVST3.cpp
      vst3/changes_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3Changes PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    set_target_properties(OpenPluginVST3Changes PROPERTIES
      OUTPUT_NAME "Changes Stub"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-changes-Info.plist")
    target_link_libraries(OpenPluginVST3Changes PRIVATE sdk "-framework CoreFoundation")
    add_executable(VST3ChangesProof vst3/changes.cpp
      "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
    target_include_directories(VST3ChangesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    target_link_libraries(VST3ChangesProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3ChangesProof OpenPluginVST3Changes)
    add_test(NAME vst3_changes_proof COMMAND VST3ChangesProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Changes>")
    # process() still allocates nothing while the latency moves under it.
    add_dependencies(VST3NoAllocProof OpenPluginVST3Changes)
    add_test(NAME vst3_noalloc_changes_proof COMMAND VST3NoAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Changes>")
    # ABI 2 events proof: the same shell over three stand-in plugins (native/vst3/events_stub.cpp):
    # an effect with a sidechain and surround layouts, an instrument, and a note effect with no
    # audio. The example has no notes, sidechain or surround layouts, so it cannot show those.
    function(op_vst3_events_stub stub_variant stub_name stub_target)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      set(OP_PRODUCT "${stub_name}")
      configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/${stub_target}-Info.plist" @ONLY)
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_library(${stub_target} MODULE
        vst3/OpenPluginVST3.cpp
        vst3/events_stub.cpp
        "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
      target_include_directories(${stub_target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_compile_definitions(${stub_target} PRIVATE STUB_VARIANT=${stub_variant})
      set_target_properties(${stub_target} PROPERTIES
        OUTPUT_NAME "${stub_name}"
        BUNDLE TRUE
        BUNDLE_EXTENSION vst3
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${stub_target}-Info.plist")
      target_link_libraries(${stub_target} PRIVATE sdk "-framework CoreFoundation")
    endfunction()
    op_vst3_events_stub(0 "Events Stub" OpenPluginVST3Events)
    op_vst3_events_stub(1 "Synth Stub" OpenPluginVST3Synth)
    op_vst3_events_stub(2 "Note Stub" OpenPluginVST3Notes)
    add_executable(VST3EventsProof vst3/events_host.cpp
      "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/eventlist.cpp")
    target_include_directories(VST3EventsProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    target_link_libraries(VST3EventsProof PRIVATE sdk "-framework CoreFoundation")
    add_dependencies(VST3EventsProof OpenPluginVST3Events OpenPluginVST3Synth OpenPluginVST3Notes)
    add_test(NAME vst3_noalloc_events_proof COMMAND VST3NoAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Events>")
    add_dependencies(VST3NoAllocProof OpenPluginVST3Events)
    add_test(NAME vst3_events_proof COMMAND VST3EventsProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Events>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3Synth>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3Notes>")
    # Channel order proof: the shell over Role Tags, every layout from mono to 9.1.6.
    if(OP_ROLE_PROOFS)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      set(OP_PRODUCT "Role Tags")
      configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-roles-Info.plist" @ONLY)
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_library(OpenPluginVST3Roles MODULE
        vst3/OpenPluginVST3.cpp
        "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
      target_include_directories(OpenPluginVST3Roles PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      set_target_properties(OpenPluginVST3Roles PROPERTIES
        OUTPUT_NAME "Role Tags"
        BUNDLE TRUE
        BUNDLE_EXTENSION vst3
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-roles-Info.plist")
      target_link_libraries(OpenPluginVST3Roles PRIVATE sdk)
      op_link_rust(OpenPluginVST3Roles "${OP_ROLE_LIB}")
      add_executable(VST3RolesProof vst3/roles_host.cpp)
      target_include_directories(VST3RolesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3RolesProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3RolesProof OpenPluginVST3Roles)
      add_test(NAME vst3_roles_proof COMMAND VST3RolesProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Roles>")
    endif()
    # Several buses (ABI 15): the shell over Drum Outs and Two Keys, and over the example,
    # which has no bus list.
    if(OP_BUSES_PROOFS)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      foreach(buses_case "Drums|Drum Outs|${OP_AUX_LIB}" "Keys|Two Keys|${OP_KEYS_LIB}")
        string(REPLACE "|" ";" buses_case "${buses_case}")
        list(GET buses_case 0 buses_tag)
        list(GET buses_case 1 OP_PRODUCT)
        list(GET buses_case 2 buses_lib)
        configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-buses-${buses_tag}-Info.plist" @ONLY)
        add_library(OpenPluginVST3${buses_tag} MODULE
          vst3/OpenPluginVST3.cpp
          "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
        target_include_directories(OpenPluginVST3${buses_tag} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
        set_target_properties(OpenPluginVST3${buses_tag} PROPERTIES
          OUTPUT_NAME "${OP_PRODUCT}"
          BUNDLE TRUE
          BUNDLE_EXTENSION vst3
          PREFIX ""
          MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-buses-${buses_tag}-Info.plist")
        target_link_libraries(OpenPluginVST3${buses_tag} PRIVATE sdk)
        op_link_rust(OpenPluginVST3${buses_tag} "${buses_lib}")
      endforeach()
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_executable(VST3BusesProof vst3/buses_host.cpp
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
      target_include_directories(VST3BusesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3BusesProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3BusesProof OpenPluginVST3Drums OpenPluginVST3Keys OpenPluginVST3)
      add_test(NAME vst3_buses_proof COMMAND VST3BusesProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Drums>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3Keys>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3>")
    endif()
    # Session data (ABI 12): the shell over examples/session_data. Every engine has the data before
    # its first block, setDirty on the main thread, no block lost to a save or load.
    if(OP_SESSION_PROOFS)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      set(OP_PRODUCT "Session Data")
      configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-session-Info.plist" @ONLY)
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_library(OpenPluginVST3Session MODULE
        vst3/OpenPluginVST3.cpp
        "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
      target_include_directories(OpenPluginVST3Session PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      set_target_properties(OpenPluginVST3Session PROPERTIES
        OUTPUT_NAME "Session Data"
        BUNDLE TRUE
        BUNDLE_EXTENSION vst3
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-session-Info.plist")
      target_link_libraries(OpenPluginVST3Session PRIVATE sdk)
      op_link_rust(OpenPluginVST3Session "${OP_SESSION_LIB}")
      add_executable(VST3SessionProof vst3/session_host.cpp
        "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp")
      target_include_directories(VST3SessionProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3SessionProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3SessionProof OpenPluginVST3Session)
      add_test(NAME vst3_session_data_proof COMMAND VST3SessionProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Session>")
    endif()
    # A previous plugin's state (ABI 10, road map 1.1 task 2): the shell over examples/foreign_state.
    if(OP_FOREIGN_PROOFS)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      set(OP_PRODUCT "Ported Echo")
      configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-foreign-Info.plist" @ONLY)
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_library(OpenPluginVST3Foreign MODULE
        vst3/OpenPluginVST3.cpp
        "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
      target_include_directories(OpenPluginVST3Foreign PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      set_target_properties(OpenPluginVST3Foreign PROPERTIES
        OUTPUT_NAME "Ported Echo"
        BUNDLE TRUE
        BUNDLE_EXTENSION vst3
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-foreign-Info.plist")
      target_link_libraries(OpenPluginVST3Foreign PRIVATE sdk)
      op_link_rust(OpenPluginVST3Foreign "${OP_FOREIGN_LIB}")
      add_executable(VST3ForeignProof vst3/foreign_host.cpp
        "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp")
      target_include_directories(VST3ForeignProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3ForeignProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3ForeignProof OpenPluginVST3Foreign)
      add_test(NAME vst3_foreign_state_proof COMMAND VST3ForeignProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Foreign>")
    endif()
    # Identity pinning proof (ABI 8): the shell over the four builds of Pinned. A project
    # saved with one pinned build reopens in the reordered one; the builds without pins
    # are the negative control.
    if(OP_IDENTITY_PROOFS)
      function(op_vst3_identity_build build product target)
        set(OP_PRODUCT "${product}")
        configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
        add_library(${target} MODULE
          vst3/OpenPluginVST3.cpp
          "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
        target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
        set_target_properties(${target} PROPERTIES
          OUTPUT_NAME "${product}"
          BUNDLE TRUE
          BUNDLE_EXTENSION vst3
          PREFIX ""
          MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
        target_link_libraries(${target} PRIVATE sdk)
        op_link_rust(${target} "${OP_IDENTITY_LIB_${build}}")
      endfunction()
      op_vst3_identity_build(a "Pinned A" OpenPluginVST3PinnedA)
      op_vst3_identity_build(b "Pinned B" OpenPluginVST3PinnedB)
      op_vst3_identity_build(plain_a "Plain A" OpenPluginVST3PlainA)
      op_vst3_identity_build(plain_b "Plain B" OpenPluginVST3PlainB)
      add_executable(VST3IdentityProof vst3/identity_host.cpp
        "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
      target_include_directories(VST3IdentityProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3IdentityProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3IdentityProof OpenPluginVST3PinnedA OpenPluginVST3PinnedB OpenPluginVST3PlainA OpenPluginVST3PlainB)
      add_test(NAME vst3_identity_proof COMMAND VST3IdentityProof
        "$<TARGET_BUNDLE_DIR:OpenPluginVST3PinnedA>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3PinnedB>"
        "$<TARGET_BUNDLE_DIR:OpenPluginVST3PlainA>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3PlainB>")
    endif()
    # Per-note expression proof (ABI 7): the shell over Expression Synth, note ids and
    # kNoteExpressionValueEvent in, INoteExpressionController read back.
    if(OP_EXPRESSION_PROOFS)
      set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
      set(OP_PRODUCT "Expression Synth")
      configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-expression-Info.plist" @ONLY)
      set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
      add_library(OpenPluginVST3Expression MODULE
        vst3/OpenPluginVST3.cpp
        "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
      target_include_directories(OpenPluginVST3Expression PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      set_target_properties(OpenPluginVST3Expression PROPERTIES
        OUTPUT_NAME "Expression Synth"
        BUNDLE TRUE
        BUNDLE_EXTENSION vst3
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-expression-Info.plist")
      target_link_libraries(OpenPluginVST3Expression PRIVATE sdk)
      op_link_rust(OpenPluginVST3Expression "${OP_EXPRESSION_LIB}")
      add_executable(VST3ExpressionProof vst3/expression_host.cpp
        "${OP_VST3_SDK}/public.sdk/source/vst/hosting/eventlist.cpp")
      target_include_directories(VST3ExpressionProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(VST3ExpressionProof PRIVATE sdk "-framework CoreFoundation")
      add_dependencies(VST3ExpressionProof OpenPluginVST3Expression)
      add_test(NAME vst3_expression_proof COMMAND VST3ExpressionProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3Expression>")
    endif()
    # Factory presets (ABI 14): IUnitInfo program list and program-change parameter over the
    # example (Push, Quiet), pre-change state fixtures, sample-accurate program queue points,
    # rapid apply with no audio-thread allocation, invalid choices refused, and library ABI
    # mixing (ABI 14, 15, 13 accepted; 12 refused; 13 never calls preset functions) over preset_abi_stub.cpp.
    set(OP_PRODUCT_SAVED "${OP_PRODUCT}")
    set(OP_PRODUCT "PresetAbi")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/vst3-presets-abi-Info.plist" @ONLY)
    set(OP_PRODUCT "${OP_PRODUCT_SAVED}")
    add_library(OpenPluginVST3PresetAbi MODULE
      vst3/OpenPluginVST3.cpp
      preset_abi_stub.cpp
      "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp")
    target_include_directories(OpenPluginVST3PresetAbi PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/vst3")
    set_target_properties(OpenPluginVST3PresetAbi PROPERTIES
      OUTPUT_NAME "PresetAbi"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/vst3-presets-abi-Info.plist")
    target_link_libraries(OpenPluginVST3PresetAbi PRIVATE sdk "-framework CoreFoundation")
    op_macos_exports(OpenPluginVST3PresetAbi GetPluginFactory bundleEntry bundleExit "op_stub_*")
    add_executable(VST3PresetsProof vst3/presets_host.cpp
      "${OP_VST3_SDK}/public.sdk/source/common/memorystream.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/hostclasses.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/pluginterfacesupport.cpp"
      "${OP_VST3_SDK}/public.sdk/source/vst/hosting/parameterchanges.cpp")
    target_include_directories(VST3PresetsProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(VST3PresetsProof PRIVATE sdk "-framework CoreFoundation")
    op_link_rust(VST3PresetsProof)
    add_dependencies(VST3PresetsProof OpenPluginVST3 OpenPluginVST3PresetAbi OpenPluginVST3Track)
    add_test(NAME vst3_presets_proof COMMAND VST3PresetsProof
      "$<TARGET_BUNDLE_DIR:OpenPluginVST3>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3PresetAbi>" "$<TARGET_BUNDLE_DIR:OpenPluginVST3Track>"
      "${CMAKE_CURRENT_SOURCE_DIR}/../examples/editor/tests/fixtures/pre_presets")
    set_tests_properties(vst3_presets_proof PROPERTIES TIMEOUT 60)
  endif()
  if(OP_EDITOR)
    # The editor in the VST3 shell. OP_EDITOR_PROOF_CLICK is "x;y;param":
    # a point (points from the top left) whose click edits that parameter.
    set(OP_EDITOR_PROOF_CLICK "" CACHE STRING "x;y;param for VST3EditorProof, or empty")
    enable_language(OBJCXX)
    add_executable(VST3EditorProof vst3/editor_host.mm
      "${OP_VST3_SDK}/public.sdk/source/vst/vstinitiids.cpp")
    set_source_files_properties(vst3/editor_host.mm PROPERTIES COMPILE_FLAGS "-fno-objc-arc")
    target_link_libraries(VST3EditorProof PRIVATE sdk "-framework Cocoa")
    add_dependencies(VST3EditorProof OpenPluginVST3)
    add_test(NAME vst3_editor_proof COMMAND VST3EditorProof "$<TARGET_BUNDLE_DIR:OpenPluginVST3>" ${OP_EDITOR_PROOF_CLICK})
  endif()
endif()

if(OP_BUILD_AU)
  if(NOT APPLE OR NOT EXISTS "${OP_AU_SDK}/include/AudioUnitSDK/AUEffectBase.h")
    message(FATAL_ERROR "OP_AU_SDK must point at an AudioUnitSDK checkout")
  endif()
  file(GLOB OP_AU_SDK_SOURCES CONFIGURE_DEPENDS "${OP_AU_SDK}/src/AudioUnitSDK/*.cpp")
  add_library(openplugin_au_sdk STATIC ${OP_AU_SDK_SOURCES})
  target_compile_features(openplugin_au_sdk PUBLIC cxx_std_23)
  set_target_properties(openplugin_au_sdk PROPERTIES POSITION_INDEPENDENT_CODE ON)
  target_include_directories(openplugin_au_sdk PUBLIC "${OP_AU_SDK}/include")
  target_link_libraries(openplugin_au_sdk PUBLIC "-framework AudioToolbox" "-framework CoreAudio" "-framework CoreFoundation" "-framework CoreMIDI")
  # The component type: aufx (effect), aumu (instrument) or aumf (music effect, an effect that
  # takes MIDI). "auto" asks the plugin (op_shell_kind) by building and running au/kind_probe.c
  # against OP_RUST_LIB; an effect is aufx even though every plugin's default note ports have a
  # MIDI input, so a plugin that wants aumf says -DOP_AU_TYPE=aumf. The same name is
  # @OP_AU_TYPE@ in the Info.plist and OP_AU_TYPE_CODE in the shell (op_au_type_code).
  set(OP_AU_TYPE "auto" CACHE STRING "Audio Unit component type: auto, aufx, aumu or aumf")
  if(OP_AU_TYPE STREQUAL "auto")
    unset(OP_AU_KIND_RUN CACHE)
    unset(OP_AU_KIND_COMPILE CACHE)
    try_run(OP_AU_KIND_RUN OP_AU_KIND_COMPILE
      "${CMAKE_BINARY_DIR}/au-kind-probe"
      "${CMAKE_CURRENT_SOURCE_DIR}/au/kind_probe.c"
      CMAKE_FLAGS "-DINCLUDE_DIRECTORIES=${CMAKE_CURRENT_SOURCE_DIR}/include"
      LINK_LIBRARIES "${OP_RUST_LIB}" "-framework CoreFoundation" "-framework Foundation" "-framework Security"
        "-framework SystemConfiguration" "-liconv" "-framework AppKit" "-framework CoreGraphics" "-lobjc"
      RUN_OUTPUT_VARIABLE OP_AU_KIND_OUTPUT)
    string(STRIP "${OP_AU_KIND_OUTPUT}" OP_AU_KIND_OUTPUT)
    if(OP_AU_KIND_COMPILE AND "${OP_AU_KIND_RUN}" STREQUAL "0" AND OP_AU_KIND_OUTPUT MATCHES "^(aufx|aumu|aumf)$")
      set(OP_AU_TYPE "${OP_AU_KIND_OUTPUT}")
    else()
      message(WARNING "OP_AU_TYPE=auto could not ask the plugin; building aufx. Pass -DOP_AU_TYPE=aufx|aumu|aumf.")
      set(OP_AU_TYPE "aufx")
    endif()
    message(STATUS "Audio Unit type from the plugin: ${OP_AU_TYPE}")
  elseif(NOT OP_AU_TYPE MATCHES "^(aufx|aumu|aumf)$")
    message(FATAL_ERROR "OP_AU_TYPE must be auto, aufx, aumu or aumf")
  endif()
  function(op_au_type_code out type)
    if(type STREQUAL "aumu")
      set(${out} 1 PARENT_SCOPE)
    elseif(type STREQUAL "aumf")
      set(${out} 2 PARENT_SCOPE)
    else()
      set(${out} 0 PARENT_SCOPE)
    endif()
  endfunction()
  # Every target that compiles au/OpenPluginAU.cpp says which component it is.
  function(op_au_set_type target type)
    op_au_type_code(code "${type}")
    target_compile_definitions(${target} PRIVATE OP_AU_TYPE_CODE=${code})
  endfunction()
  # The subtype and manufacturer. A plugin may pin them in its source (Plugin::au_ids,
  # op_shell_au_code, ABI 8): au/kind_probe.c, linked with the plugin's library and run with
  # "codes", asks it. op_au_pinned_codes sets <prefix>_SUBTYPE and <prefix>_MANUFACTURER to
  # the pinned codes, or to "" when the plugin pins none or could not be asked.
  function(op_au_pinned_codes rust_lib prefix)
    string(MAKE_C_IDENTIFIER "${prefix}" probe_name)
    unset(OP_AU_CODES_RUN CACHE)
    unset(OP_AU_CODES_COMPILE CACHE)
    try_run(OP_AU_CODES_RUN OP_AU_CODES_COMPILE
      "${CMAKE_BINARY_DIR}/au-codes-probe-${probe_name}"
      "${CMAKE_CURRENT_SOURCE_DIR}/au/kind_probe.c"
      CMAKE_FLAGS "-DINCLUDE_DIRECTORIES=${CMAKE_CURRENT_SOURCE_DIR}/include"
      LINK_LIBRARIES "${rust_lib}" "-framework CoreFoundation" "-framework Foundation" "-framework Security"
        "-framework SystemConfiguration" "-liconv" "-framework AppKit" "-framework CoreGraphics" "-lobjc"
      RUN_OUTPUT_VARIABLE OP_AU_CODES_OUTPUT
      ARGS codes)
    string(STRIP "${OP_AU_CODES_OUTPUT}" OP_AU_CODES_OUTPUT)
    set(${prefix}_SUBTYPE "" PARENT_SCOPE)
    set(${prefix}_MANUFACTURER "" PARENT_SCOPE)
    if(OP_AU_CODES_COMPILE AND "${OP_AU_CODES_RUN}" STREQUAL "0")
      if(OP_AU_CODES_OUTPUT MATCHES "^pinned (....) (....)$")
        set(${prefix}_SUBTYPE "${CMAKE_MATCH_1}" PARENT_SCOPE)
        set(${prefix}_MANUFACTURER "${CMAKE_MATCH_2}" PARENT_SCOPE)
      endif()
    else()
      message(STATUS "Audio Unit codes: could not ask ${rust_lib} for pinned codes; using the build's")
    endif()
  endfunction()
  # Pinned codes are used when the build gives none (OP_AU_SUBTYPE / OP_AU_MANUFACTURER empty
  # or left at "OPSh"); a build that gives other codes than the pinned ones stops, because
  # the host would see a different plugin from the one the source names. A plugin without
  # pins takes the build's, as always.
  op_au_pinned_codes("${OP_RUST_LIB}" OP_AU_PINNED)
  if(OP_AU_PINNED_SUBTYPE)
    foreach(code SUBTYPE MANUFACTURER)
      if("${OP_AU_${code}}" STREQUAL "" OR "${OP_AU_${code}}" STREQUAL "OPSh")
        set(OP_AU_${code} "${OP_AU_PINNED_${code}}")
      elseif(NOT "${OP_AU_${code}}" STREQUAL "${OP_AU_PINNED_${code}}")
        message(FATAL_ERROR "OP_AU_${code}=${OP_AU_${code}}, but the plugin pins '${OP_AU_PINNED_${code}}' (Plugin::au_ids). Drop the build option or change the pin: a released Audio Unit keeps its codes.")
      endif()
    endforeach()
    message(STATUS "Audio Unit codes pinned by the plugin: ${OP_AU_SUBTYPE} ${OP_AU_MANUFACTURER}")
  endif()
  foreach(code SUBTYPE MANUFACTURER)
    string(LENGTH "${OP_AU_${code}}" OP_AU_CODE_LENGTH)
    if(NOT OP_AU_CODE_LENGTH EQUAL 4)
      message(FATAL_ERROR "OP_AU_${code} must be four characters: pass it (--au-subtype, --au-manufacturer) or pin the codes in the plugin (Plugin::au_ids)")
    endif()
  endforeach()
  # An ARA Audio Unit says so in its component tags, so hosts know without loading it.
  if(OP_ARA_SDK)
    set(OP_AU_EXTRA "<key>tags</key><array><string>ARA</string></array>")
  endif()
  configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-Info.plist" @ONLY)
  set(OP_AU_EXTRA "")
  add_library(OpenPluginAU MODULE au/OpenPluginAU.cpp)
  op_au_set_type(OpenPluginAU "${OP_AU_TYPE}")
  if(OP_EDITOR)
    target_sources(OpenPluginAU PRIVATE au/OpenPluginAUView.mm)
    target_compile_definitions(OpenPluginAU PRIVATE
      "OP_AU_BUNDLE_ID=\"${OP_BUNDLE_ID}.au\""
      "OP_AU_VIEW_CLASS=OpenPluginAUViewFactory_${OP_CLASS_SUFFIX}"
      "OP_AU_VIEW_CLASS_NAME=\"OpenPluginAUViewFactory_${OP_CLASS_SUFFIX}\""
      "OP_AU_CONTAINER_CLASS=OpenPluginAUView_${OP_CLASS_SUFFIX}")
    target_link_libraries(OpenPluginAU PRIVATE "-framework Cocoa" "-framework AudioUnit")
  endif()
  target_compile_features(OpenPluginAU PRIVATE cxx_std_23)
  target_include_directories(OpenPluginAU PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
  set_target_properties(OpenPluginAU PROPERTIES
    OUTPUT_NAME "${OP_PRODUCT}"
    BUNDLE TRUE
    BUNDLE_EXTENSION component
    PREFIX ""
    MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-Info.plist")
  target_link_libraries(OpenPluginAU PRIVATE openplugin_au_sdk)
  op_link_rust(OpenPluginAU)
  # The factory function Info.plist names.
  op_macos_exports(OpenPluginAU OpenPluginAUFactory)
  # ARA 2 in the Audio Unit too (ara/ara_glue.h), from the same ARA SDK checkout.
  if(OP_ARA_SDK)
    target_sources(OpenPluginAU PRIVATE
      ara/ara_glue.cpp
      "${OP_ARA_SDK}/ARA_Library/PlugIn/ARAPlug.cpp"
      "${OP_ARA_SDK}/ARA_Library/Dispatch/ARAPlugInDispatch.cpp"
      "${OP_ARA_SDK}/ARA_Library/Utilities/ARAChannelFormat.cpp"
      "${OP_ARA_SDK}/ARA_Library/Utilities/ARAPitchInterpretation.cpp"
      "${OP_ARA_SDK}/ARA_Library/Debug/ARADebug.c")
    target_include_directories(OpenPluginAU PRIVATE "${OP_ARA_SDK}")
    target_compile_definitions(OpenPluginAU PRIVATE OP_HAS_ARA=1 ARA_VALIDATE_API_CALLS=0)
    add_custom_command(TARGET OpenPluginAU POST_BUILD
      COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_BUNDLE_DIR:OpenPluginAU>/Contents/Resources"
      COMMAND ${CMAKE_COMMAND} -E copy "${OP_ARA_SDK}/ARA_Library/LICENSE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginAU>/Contents/Resources/ARA-SDK-LICENSE.txt"
      COMMAND ${CMAKE_COMMAND} -E copy "${OP_ARA_SDK}/NOTICE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginAU>/Contents/Resources/ARA-SDK-NOTICE.txt"
      COMMAND codesign --force --sign - "$<TARGET_BUNDLE_DIR:OpenPluginAU>")
  endif()
  add_custom_command(TARGET OpenPluginAU POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_BUNDLE_DIR:OpenPluginAU>/Contents/Resources"
    COMMAND ${CMAKE_COMMAND} -E copy "${OP_AU_SDK}/LICENSE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginAU>/Contents/Resources/AudioUnitSDK-LICENSE.txt"
    # Sign again (ad hoc) after changing the bundle, or registration refuses it.
    COMMAND codesign --force --sign - "$<TARGET_BUNDLE_DIR:OpenPluginAU>")
  add_executable(AUProof au/host.cpp)
  target_include_directories(AUProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(AUProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
  op_link_rust(AUProof)
  add_dependencies(AUProof OpenPluginAU)
  add_test(NAME au_proof COMMAND AUProof "$<TARGET_BUNDLE_DIR:OpenPluginAU>")
  add_library(OpenPluginAllocHook SHARED au/alloc_hook.cpp)
  add_executable(AUAllocProof au/alloc_host.cpp)
  target_include_directories(AUAllocProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
  target_link_libraries(AUAllocProof PRIVATE OpenPluginAllocHook "-framework AudioToolbox" "-framework CoreFoundation")
  op_link_rust(AUAllocProof)
  add_dependencies(AUAllocProof OpenPluginAU)
  add_test(NAME au_alloc_proof COMMAND AUAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginAU>")
  if(OP_EDITOR)
    # The editor in the Audio Unit shell. Same OP_EDITOR_PROOF_CLICK ("x;y;param")
    # as the VST3 proof; empty clicks the Warm toggle of examples/editor.
    set(OP_EDITOR_PROOF_CLICK "" CACHE STRING "x;y;param for VST3EditorProof and AUEditorProof, or empty")
    enable_language(OBJCXX)
    add_executable(AUEditorProof au/editor_host.mm)
    set_source_files_properties(au/editor_host.mm PROPERTIES COMPILE_FLAGS "-fno-objc-arc")
    target_include_directories(AUEditorProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUEditorProof PRIVATE "-framework Cocoa" "-framework AudioToolbox" "-framework AudioUnit" "-framework CoreFoundation")
    add_dependencies(AUEditorProof OpenPluginAU)
    add_test(NAME au_editor_proof COMMAND AUEditorProof "$<TARGET_BUNDLE_DIR:OpenPluginAU>" ${OP_EDITOR_PROOF_CLICK})
  endif()
  if(NOT OP_EDITOR)
    # The same shell source over a C++ stand-in plugin that reports 37 samples of
    # latency, which the SDK example (latency 0) cannot exercise. Test only.
    function(op_au_latency_plist)
      set(OP_PRODUCT "LatencyTest")
      set(OP_BUNDLE_ID "com.opengrid.test.latency")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "LtTs")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-latency-Info.plist" @ONLY)
    endfunction()
    op_au_latency_plist()
    add_library(OpenPluginAULatency MODULE au/OpenPluginAU.cpp au/latency_shell.cpp)
    op_au_set_type(OpenPluginAULatency aufx)
    target_compile_features(OpenPluginAULatency PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAULatency PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAULatency PROPERTIES
      OUTPUT_NAME "LatencyTest"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-latency-Info.plist")
    target_link_libraries(OpenPluginAULatency PRIVATE openplugin_au_sdk)
    add_executable(AUBypassProof au/bypass_host.cpp)
    target_include_directories(AUBypassProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUBypassProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUBypassProof OpenPluginAULatency)
    add_test(NAME au_bypass_proof COMMAND AUBypassProof "$<TARGET_BUNDLE_DIR:OpenPluginAULatency>")
    # 64-bit audio (ABI 15): the same stand-in built to take doubles. Float64 streams are accepted,
    # and a sample that float cannot hold comes back bit-equal, also through the bypass delay;
    # the example (no opt-in) refuses Float64.
    function(op_au_f64_plist)
      set(OP_PRODUCT "F64Test")
      set(OP_BUNDLE_ID "com.opengrid.test.f64")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "F6Ts")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-f64-Info.plist" @ONLY)
    endfunction()
    op_au_f64_plist()
    add_library(OpenPluginAUF64 MODULE au/OpenPluginAU.cpp au/latency_shell.cpp)
    op_au_set_type(OpenPluginAUF64 aufx)
    target_compile_definitions(OpenPluginAUF64 PRIVATE OP_STUB_F64=1)
    target_compile_features(OpenPluginAUF64 PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAUF64 PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAUF64 PROPERTIES
      OUTPUT_NAME "F64Test"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-f64-Info.plist")
    target_link_libraries(OpenPluginAUF64 PRIVATE openplugin_au_sdk)
    add_executable(AUF64Proof au/f64_host.cpp)
    target_include_directories(AUF64Proof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUF64Proof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUF64Proof OpenPluginAUF64 OpenPluginAU)
    add_test(NAME au_f64_proof COMMAND AUF64Proof "$<TARGET_BUNDLE_DIR:OpenPluginAUF64>" "$<TARGET_BUNDLE_DIR:OpenPluginAU>")
    # No allocation in a render on doubles either.
    add_dependencies(AUAllocProof OpenPluginAUF64)
    add_test(NAME au_alloc_f64_proof COMMAND AUAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginAUF64>" f64)
    # Allocation with a non-zero latency: the delay line runs.
    add_test(NAME au_alloc_latency_proof COMMAND AUAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginAULatency>")
    set_tests_properties(au_alloc_latency_proof PROPERTIES DEPENDS au_bypass_proof)
    # Plugin state through kAudioUnitProperty_ClassInfo, over a stand-in with a chunk of its own.
    function(op_au_state_plist)
      set(OP_PRODUCT "StateTest")
      set(OP_BUNDLE_ID "com.opengrid.test.state")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "StTs")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-state-Info.plist" @ONLY)
    endfunction()
    op_au_state_plist()
    add_library(OpenPluginAUState MODULE au/OpenPluginAU.cpp au/state_shell.cpp)
    op_au_set_type(OpenPluginAUState aufx)
    target_compile_features(OpenPluginAUState PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAUState PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAUState PROPERTIES
      OUTPUT_NAME "StateTest"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-state-Info.plist")
    target_link_libraries(OpenPluginAUState PRIVATE openplugin_au_sdk)
    add_executable(AUStateProof au/state_host.cpp)
    target_compile_features(AUStateProof PRIVATE cxx_std_23)
    target_include_directories(AUStateProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUStateProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUStateProof OpenPluginAUState)
    add_test(NAME au_state_proof COMMAND AUStateProof "$<TARGET_BUNDLE_DIR:OpenPluginAUState>")
    # Parameter text over a stand-in with a choice parameter, which the SDK example lacks.
    function(op_au_text_plist)
      set(OP_PRODUCT "TextTest")
      set(OP_BUNDLE_ID "com.opengrid.test.text")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "TxTs")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-text-Info.plist" @ONLY)
    endfunction()
    op_au_text_plist()
    add_library(OpenPluginAUText MODULE au/OpenPluginAU.cpp au/text_shell.cpp)
    op_au_set_type(OpenPluginAUText aufx)
    target_compile_features(OpenPluginAUText PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAUText PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAUText PROPERTIES
      OUTPUT_NAME "TextTest"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-text-Info.plist")
    target_link_libraries(OpenPluginAUText PRIVATE openplugin_au_sdk)
    add_executable(AUTextProof au/text_host.cpp)
    target_include_directories(AUTextProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUTextProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUTextProof OpenPluginAUText)
    add_test(NAME au_text_proof COMMAND AUTextProof "$<TARGET_BUNDLE_DIR:OpenPluginAUText>")
    # Telling the host about changes (shell ABI 6): the shell over the stand-in whose latency
    # follows its parameter (vst3/changes_stub.cpp, shared with the VST3 proof), with a host that
    # listens to the latency and parameter properties and runs the main run loop.
    function(op_au_changes_plist)
      set(OP_PRODUCT "ChangesTest")
      set(OP_BUNDLE_ID "com.opengrid.test.changes")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "ChTs")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-changes-Info.plist" @ONLY)
    endfunction()
    op_au_changes_plist()
    add_library(OpenPluginAUChanges MODULE au/OpenPluginAU.cpp vst3/changes_stub.cpp)
    op_au_set_type(OpenPluginAUChanges aufx)
    target_compile_features(OpenPluginAUChanges PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAUChanges PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAUChanges PROPERTIES
      OUTPUT_NAME "ChangesTest"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-changes-Info.plist")
    target_link_libraries(OpenPluginAUChanges PRIVATE openplugin_au_sdk)
    add_executable(AUChangesProof au/changes_host.cpp)
    target_include_directories(AUChangesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
    target_link_libraries(AUChangesProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUChangesProof OpenPluginAUChanges)
    add_test(NAME au_changes_proof COMMAND AUChangesProof "$<TARGET_BUNDLE_DIR:OpenPluginAUChanges>")
    # The render path still allocates nothing while the latency moves under it.
    add_dependencies(AUAllocProof OpenPluginAUChanges)
    add_test(NAME au_alloc_changes_proof COMMAND AUAllocProof "$<TARGET_BUNDLE_DIR:OpenPluginAUChanges>")
    set_tests_properties(au_alloc_changes_proof PROPERTIES DEPENDS au_changes_proof)
    # Shell ABI 2 parity (events, MIDI in and out, transport, sidechain, layouts, offline, the ABI
    # check) over au/probe_shell.cpp, a stand-in that implements all of ABI 2 and reports what it
    # received. Five components of the same shell source: an effect (aufx), an instrument (aumu), a
    # music effect (aumf), and two effects whose library reports OP_SHELL_ABI + 1 (newer than the shell, accepted) and ABI 2 (older than OP_SHELL_ABI, refused).
    function(op_au_probe_bundle target product subtype type kind abi)
      set(OP_PRODUCT "${product}")
      set(OP_BUNDLE_ID "com.opengrid.test.${subtype}")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "${subtype}")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "${type}")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
      add_library(${target} MODULE au/OpenPluginAU.cpp au/probe_shell.cpp)
      op_au_set_type(${target} ${type})
      target_compile_definitions(${target} PRIVATE OP_PROBE_KIND=${kind} OP_PROBE_ABI=${abi})
      target_compile_features(${target} PRIVATE cxx_std_23)
      target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
      set_target_properties(${target} PROPERTIES
        OUTPUT_NAME "${product}"
        BUNDLE TRUE
        BUNDLE_EXTENSION component
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
      target_link_libraries(${target} PRIVATE openplugin_au_sdk)
    endfunction()
    op_au_probe_bundle(OpenPluginAUProbeFx "ProbeFx" "PrFx" aufx 0 OP_SHELL_ABI)
    op_au_probe_bundle(OpenPluginAUProbeInst "ProbeInst" "PrIn" aumu 1 OP_SHELL_ABI)
    op_au_probe_bundle(OpenPluginAUProbeMidiFx "ProbeMidiFx" "PrMf" aumf 2 OP_SHELL_ABI)
    op_au_probe_bundle(OpenPluginAUProbeNewer "ProbeNewer" "PrNw" aufx 0 "(OP_SHELL_ABI+1)")
    op_au_probe_bundle(OpenPluginAUProbeOlder "ProbeOlder" "PrOl" aufx 0 2)
    add_executable(AUEventsProof au/events_host.cpp)
    target_compile_features(AUEventsProof PRIVATE cxx_std_23)
    target_include_directories(AUEventsProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
    target_link_libraries(AUEventsProof PRIVATE OpenPluginAllocHook "-framework AudioToolbox" "-framework CoreFoundation" "-framework CoreMIDI")
    add_dependencies(AUEventsProof OpenPluginAUProbeFx OpenPluginAUProbeInst OpenPluginAUProbeMidiFx OpenPluginAUProbeNewer OpenPluginAUProbeOlder)
    add_test(NAME au_events_proof COMMAND AUEventsProof
      "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeFx>" "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeInst>"
      "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeMidiFx>" "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeNewer>"
      "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeOlder>")
    # Identity pinning proof (ABI 8): the shell over the four builds of Pinned. The pinned
    # builds are given no subtype or manufacturer: their Info.plist gets the codes the
    # plugin pins, asked for as the main bundle's are. The builds without pins get codes
    # from here, the same for both (they are one plugin in two versions).
    if(OP_IDENTITY_PROOFS)
      function(op_au_identity_build build product target subtype manufacturer)
        op_au_pinned_codes("${OP_IDENTITY_LIB_${build}}" pinned)
        if(pinned_SUBTYPE)
          if(subtype)
            message(FATAL_ERROR "${product}: the plugin pins Audio Unit codes; the proof must give none")
          endif()
          set(subtype "${pinned_SUBTYPE}")
          set(manufacturer "${pinned_MANUFACTURER}")
        endif()
        if(NOT subtype)
          message(FATAL_ERROR "${product}: no Audio Unit codes, pinned or given")
        endif()
        set(OP_PRODUCT "${product}")
        string(MAKE_C_IDENTIFIER "${product}" product_id)
        set(OP_BUNDLE_ID "com.opengrid.test.${product_id}")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "${subtype}")
        set(OP_AU_MANUFACTURER "${manufacturer}")
        set(OP_AU_TYPE "aufx")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
        add_library(${target} MODULE au/OpenPluginAU.cpp)
        op_au_set_type(${target} aufx)
        target_compile_features(${target} PRIVATE cxx_std_23)
        target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
        set_target_properties(${target} PROPERTIES
          OUTPUT_NAME "${product}"
          BUNDLE TRUE
          BUNDLE_EXTENSION component
          PREFIX ""
          MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
        target_link_libraries(${target} PRIVATE openplugin_au_sdk)
        op_link_rust(${target} "${OP_IDENTITY_LIB_${build}}")
      endfunction()
      op_au_identity_build(a "Pinned A" OpenPluginAUPinnedA "" "")
      op_au_identity_build(b "Pinned B" OpenPluginAUPinnedB "" "")
      op_au_identity_build(plain_a "Plain A" OpenPluginAUPlainA "Plan" "OpTs")
      op_au_identity_build(plain_b "Plain B" OpenPluginAUPlainB "Plan" "OpTs")
      add_executable(AUIdentityProof au/identity_host.cpp)
      target_include_directories(AUIdentityProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
      target_link_libraries(AUIdentityProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
      add_dependencies(AUIdentityProof OpenPluginAUPinnedA OpenPluginAUPinnedB OpenPluginAUPlainA OpenPluginAUPlainB)
      add_test(NAME au_identity_proof COMMAND AUIdentityProof
        "$<TARGET_BUNDLE_DIR:OpenPluginAUPinnedA>" "$<TARGET_BUNDLE_DIR:OpenPluginAUPinnedB>"
        "$<TARGET_BUNDLE_DIR:OpenPluginAUPlainA>" "$<TARGET_BUNDLE_DIR:OpenPluginAUPlainB>")
    endif()
    # Channel order proof: the shell over Role Tags, every layout from mono to 9.1.6.
    if(OP_ROLE_PROOFS)
      function(op_au_roles_plist)
        set(OP_PRODUCT "RoleTags")
        set(OP_BUNDLE_ID "com.opengrid.test.roletags")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "RlTg")
        set(OP_AU_MANUFACTURER "OpTs")
        set(OP_AU_TYPE "aufx")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-roles-Info.plist" @ONLY)
      endfunction()
      op_au_roles_plist()
      add_library(OpenPluginAURoles MODULE au/OpenPluginAU.cpp)
      op_au_set_type(OpenPluginAURoles aufx)
      target_compile_features(OpenPluginAURoles PRIVATE cxx_std_23)
      target_include_directories(OpenPluginAURoles PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
      set_target_properties(OpenPluginAURoles PROPERTIES
        OUTPUT_NAME "RoleTags"
        BUNDLE TRUE
        BUNDLE_EXTENSION component
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-roles-Info.plist")
      target_link_libraries(OpenPluginAURoles PRIVATE openplugin_au_sdk)
      op_link_rust(OpenPluginAURoles "${OP_ROLE_LIB}")
      add_executable(AURolesProof au/roles_host.cpp)
      target_compile_features(AURolesProof PRIVATE cxx_std_23)
      target_include_directories(AURolesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
      target_link_libraries(AURolesProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
      add_dependencies(AURolesProof OpenPluginAURoles)
      add_test(NAME au_roles_proof COMMAND AURolesProof "$<TARGET_BUNDLE_DIR:OpenPluginAURoles>")
    endif()
    # Several buses (ABI 15): the shell over Drum Outs and Two Keys, over examples/gain or the
    # example (no bus list), and over the probe with a 5.1 input and output of its own.
    if(OP_BUSES_PROOFS)
      function(op_au_buses_bundle target product subtype type lib)
        set(OP_PRODUCT "${product}")
        set(OP_BUNDLE_ID "com.opengrid.test.${subtype}")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "${subtype}")
        set(OP_AU_MANUFACTURER "OpTs")
        set(OP_AU_TYPE "${type}")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
        add_library(${target} MODULE au/OpenPluginAU.cpp)
        op_au_set_type(${target} ${type})
        target_compile_features(${target} PRIVATE cxx_std_23)
        target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
        set_target_properties(${target} PROPERTIES
          OUTPUT_NAME "${product}"
          BUNDLE TRUE
          BUNDLE_EXTENSION component
          PREFIX ""
          MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
        target_link_libraries(${target} PRIVATE openplugin_au_sdk)
        op_link_rust(${target} "${lib}")
      endfunction()
      op_au_buses_bundle(OpenPluginAUDrums "Drum Outs" "DrOu" aumu "${OP_AUX_LIB}")
      op_au_buses_bundle(OpenPluginAUKeys "Two Keys" "TwKe" aufx "${OP_KEYS_LIB}")
      # The plugin without a list: examples/gain when its archive is there, else the example.
      set(OP_AU_PLAIN OpenPluginAU)
      if(EXISTS "${OP_RUST_LIB_DIR}/libexample_gain.a")
        op_au_buses_bundle(OpenPluginAUGain "Gain" "Gain" aufx "${OP_RUST_LIB_DIR}/libexample_gain.a")
        set(OP_AU_PLAIN OpenPluginAUGain)
      endif()
      op_au_probe_bundle(OpenPluginAUProbeBuses "ProbeBuses" "PrBu" aumf 2 OP_SHELL_ABI)
      target_compile_definitions(OpenPluginAUProbeBuses PRIVATE OP_PROBE_BUSES=1)
      add_executable(AUBusesProof au/buses_host.cpp)
      target_compile_features(AUBusesProof PRIVATE cxx_std_23)
      target_include_directories(AUBusesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
      target_link_libraries(AUBusesProof PRIVATE OpenPluginAllocHook "-framework AudioToolbox" "-framework CoreFoundation" "-framework CoreMIDI")
      add_dependencies(AUBusesProof OpenPluginAUDrums OpenPluginAUKeys OpenPluginAUProbeBuses ${OP_AU_PLAIN})
      add_test(NAME au_buses_proof COMMAND AUBusesProof "$<TARGET_BUNDLE_DIR:OpenPluginAUDrums>" "$<TARGET_BUNDLE_DIR:OpenPluginAUKeys>" "$<TARGET_BUNDLE_DIR:OpenPluginAUProbeBuses>" "$<TARGET_BUNDLE_DIR:${OP_AU_PLAIN}>")
    endif()
    # Session data (ABI 12): the shell over examples/session_data. Every engine has the data before
    # its first render, the ClassInfo notice, no render lost to a save or restore, refusals.
    if(OP_SESSION_PROOFS)
      function(op_au_session_plist)
        set(OP_PRODUCT "SessionData")
        set(OP_BUNDLE_ID "com.opengrid.test.sessiondata")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "SsDt")
        set(OP_AU_MANUFACTURER "OpTs")
        set(OP_AU_TYPE "aufx")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-session-Info.plist" @ONLY)
      endfunction()
      op_au_session_plist()
      add_library(OpenPluginAUSession MODULE au/OpenPluginAU.cpp)
      op_au_set_type(OpenPluginAUSession aufx)
      target_compile_features(OpenPluginAUSession PRIVATE cxx_std_23)
      target_include_directories(OpenPluginAUSession PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
      set_target_properties(OpenPluginAUSession PROPERTIES
        OUTPUT_NAME "SessionData"
        BUNDLE TRUE
        BUNDLE_EXTENSION component
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-session-Info.plist")
      target_link_libraries(OpenPluginAUSession PRIVATE openplugin_au_sdk)
      op_link_rust(OpenPluginAUSession "${OP_SESSION_LIB}")
      add_executable(AUSessionProof au/session_host.cpp)
      target_compile_features(AUSessionProof PRIVATE cxx_std_23)
      target_include_directories(AUSessionProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
      target_link_libraries(AUSessionProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
      add_dependencies(AUSessionProof OpenPluginAUSession)
      add_test(NAME au_session_data_proof COMMAND AUSessionProof "$<TARGET_BUNDLE_DIR:OpenPluginAUSession>")
    endif()
    # A previous plugin's state (ABI 10, road map 1.1 task 2): the shell over examples/foreign_state.
    if(OP_FOREIGN_PROOFS)
      function(op_au_foreign_plist)
        set(OP_PRODUCT "PortedEcho")
        set(OP_BUNDLE_ID "com.opengrid.test.portedecho")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "PtEc")
        set(OP_AU_MANUFACTURER "OpTs")
        set(OP_AU_TYPE "aufx")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-foreign-Info.plist" @ONLY)
      endfunction()
      op_au_foreign_plist()
      add_library(OpenPluginAUForeign MODULE au/OpenPluginAU.cpp)
      op_au_set_type(OpenPluginAUForeign aufx)
      target_compile_features(OpenPluginAUForeign PRIVATE cxx_std_23)
      target_include_directories(OpenPluginAUForeign PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
      set_target_properties(OpenPluginAUForeign PROPERTIES
        OUTPUT_NAME "PortedEcho"
        BUNDLE TRUE
        BUNDLE_EXTENSION component
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-foreign-Info.plist")
      target_link_libraries(OpenPluginAUForeign PRIVATE openplugin_au_sdk)
      op_link_rust(OpenPluginAUForeign "${OP_FOREIGN_LIB}")
      add_executable(AUForeignProof au/foreign_host.cpp)
      target_compile_features(AUForeignProof PRIVATE cxx_std_23)
      target_include_directories(AUForeignProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
      target_link_libraries(AUForeignProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
      add_dependencies(AUForeignProof OpenPluginAUForeign)
      add_test(NAME au_foreign_state_proof COMMAND AUForeignProof "$<TARGET_BUNDLE_DIR:OpenPluginAUForeign>")
    endif()
    # kAudioUnitProperty_SupportsMPE (0.7 task 4): 1 from the shell over Expression Synth,
    # which asks for MPE; 0 from the shell over the example, which does not.
    add_executable(AUMpeProof au/mpe_host.cpp)
    target_compile_features(AUMpeProof PRIVATE cxx_std_23)
    target_include_directories(AUMpeProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
    target_link_libraries(AUMpeProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    add_dependencies(AUMpeProof OpenPluginAU)
    add_test(NAME au_mpe_proof_off COMMAND AUMpeProof "$<TARGET_BUNDLE_DIR:OpenPluginAU>" 0)
    if(OP_EXPRESSION_PROOFS)
      function(op_au_expression_plist)
        set(OP_PRODUCT "ExpressionSynth")
        set(OP_BUNDLE_ID "com.opengrid.test.expression")
        set(OP_VERSION "1")
        set(OP_MANUFACTURER "OpenPlugin")
        set(OP_AU_SUBTYPE "ExSy")
        set(OP_AU_MANUFACTURER "OpTs")
        set(OP_AU_TYPE "aumu")
        configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-expression-Info.plist" @ONLY)
      endfunction()
      op_au_expression_plist()
      add_library(OpenPluginAUExpression MODULE au/OpenPluginAU.cpp)
      op_au_set_type(OpenPluginAUExpression aumu)
      target_compile_features(OpenPluginAUExpression PRIVATE cxx_std_23)
      target_include_directories(OpenPluginAUExpression PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
      set_target_properties(OpenPluginAUExpression PROPERTIES
        OUTPUT_NAME "ExpressionSynth"
        BUNDLE TRUE
        BUNDLE_EXTENSION component
        PREFIX ""
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-expression-Info.plist")
      target_link_libraries(OpenPluginAUExpression PRIVATE openplugin_au_sdk)
      op_link_rust(OpenPluginAUExpression "${OP_EXPRESSION_LIB}")
      add_dependencies(AUMpeProof OpenPluginAUExpression)
      add_test(NAME au_mpe_proof COMMAND AUMpeProof "$<TARGET_BUNDLE_DIR:OpenPluginAUExpression>" 1)
    endif()
    # Factory presets (ABI 14): kAudioUnitProperty_FactoryPresets and PresentPreset over the example
    # (Push, Quiet), parameter listeners and ClassInfo/PresentPreset notices, pre-change ClassInfo
    # fixtures, invalid choices refused, rapid apply with no render-thread allocation, and library
    # ABI mixing over preset_abi_stub.cpp.
    function(op_au_presets_abi_plist)
      set(OP_PRODUCT "PresetAbi")
      set(OP_BUNDLE_ID "com.opengrid.test.presetsabi")
      set(OP_VERSION "1")
      set(OP_MANUFACTURER "OpenPlugin")
      set(OP_AU_SUBTYPE "PrAb")
      set(OP_AU_MANUFACTURER "OpTs")
      set(OP_AU_TYPE "aufx")
      configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-presets-abi-Info.plist" @ONLY)
    endfunction()
    op_au_presets_abi_plist()
    add_library(OpenPluginAUPresetAbi MODULE au/OpenPluginAU.cpp preset_abi_stub.cpp)
    op_au_set_type(OpenPluginAUPresetAbi aufx)
    target_compile_features(OpenPluginAUPresetAbi PRIVATE cxx_std_23)
    target_include_directories(OpenPluginAUPresetAbi PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
    set_target_properties(OpenPluginAUPresetAbi PROPERTIES
      OUTPUT_NAME "PresetAbi"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-presets-abi-Info.plist")
    target_link_libraries(OpenPluginAUPresetAbi PRIVATE openplugin_au_sdk)
    op_macos_exports(OpenPluginAUPresetAbi OpenPluginAUFactory "op_stub_*")
    add_executable(AUPresetsProof au/presets_host.cpp)
    target_compile_features(AUPresetsProof PRIVATE cxx_std_23)
    target_include_directories(AUPresetsProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au")
    target_link_libraries(AUPresetsProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
    op_link_rust(AUPresetsProof)
    add_dependencies(AUPresetsProof OpenPluginAU OpenPluginAUPresetAbi)
    add_test(NAME au_presets_proof COMMAND AUPresetsProof
      "$<TARGET_BUNDLE_DIR:OpenPluginAU>" "$<TARGET_BUNDLE_DIR:OpenPluginAUPresetAbi>"
      "${CMAKE_CURRENT_SOURCE_DIR}/../examples/editor/tests/fixtures/pre_presets")
    set_tests_properties(au_presets_proof PROPERTIES TIMEOUT 60)
  endif()
  # The host's track (kAudioUnitProperty_ContextName): the shell over the stand-in that records
  # op_shell_set_track_info (vst3/track_stub.cpp, shared with the VST3 proof), because the example
  # keeps no track to read back. Built with the editor off and on: with OP_EDITOR the component
  # also has the shell's Cocoa view over a recording editor (include/stub_editor.h), so the proof
  # reads back what the editor was told too.
  function(op_au_track_plist)
    set(OP_PRODUCT "TrackTest")
    set(OP_BUNDLE_ID "com.opengrid.test.track")
    set(OP_VERSION "1")
    set(OP_MANUFACTURER "OpenPlugin")
    set(OP_AU_SUBTYPE "TkTs")
    set(OP_AU_MANUFACTURER "OpTs")
    set(OP_AU_TYPE "aufx")
    configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/au-track-Info.plist" @ONLY)
  endfunction()
  op_au_track_plist()
  add_library(OpenPluginAUTrack MODULE au/OpenPluginAU.cpp vst3/track_stub.cpp)
  op_au_set_type(OpenPluginAUTrack aufx)
  target_compile_features(OpenPluginAUTrack PRIVATE cxx_std_23)
  target_include_directories(OpenPluginAUTrack PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include")
  set_target_properties(OpenPluginAUTrack PROPERTIES
    OUTPUT_NAME "TrackTest"
    BUNDLE TRUE
    BUNDLE_EXTENSION component
    PREFIX ""
    MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/au-track-Info.plist")
  target_link_libraries(OpenPluginAUTrack PRIVATE openplugin_au_sdk)
  add_executable(AUTrackProof au/track_host.mm)
  set_source_files_properties(au/track_host.mm PROPERTIES COMPILE_FLAGS "-fno-objc-arc")
  target_include_directories(AUTrackProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include")
  target_link_libraries(AUTrackProof PRIVATE "-framework AudioToolbox" "-framework CoreFoundation")
  if(OP_EDITOR)
    target_sources(OpenPluginAUTrack PRIVATE au/OpenPluginAUView.mm au/track_editor_stub.cpp)
    target_compile_definitions(OpenPluginAUTrack PRIVATE
      "OP_AU_BUNDLE_ID=\"com.opengrid.test.track.au\""
      "OP_AU_VIEW_CLASS=OpenPluginAUViewFactory_TrackTest"
      "OP_AU_VIEW_CLASS_NAME=\"OpenPluginAUViewFactory_TrackTest\""
      "OP_AU_CONTAINER_CLASS=OpenPluginAUView_TrackTest")
    target_link_libraries(OpenPluginAUTrack PRIVATE "-framework Cocoa" "-framework AudioUnit")
    target_link_libraries(AUTrackProof PRIVATE "-framework Cocoa" "-framework AudioUnit")
  endif()
  add_dependencies(AUTrackProof OpenPluginAUTrack)
  add_test(NAME au_track_proof COMMAND AUTrackProof "$<TARGET_BUNDLE_DIR:OpenPluginAUTrack>")
endif()

# ARA proofs (shell ABI 11, docs/ARA.md): the VST3, Audio Unit and CLAP shells built with ARA
# over ARA Example (examples/ara), driven by an in-process ARA host (ara/ara_host.cpp) through
# each format's own binding: sources and regions added, moved and removed, the roles and regions
# of two instances, the plugin's playback per region, the archive stored, restored, refused when
# damaged. They need an ARA SDK checkout as -DOP_ARA_PROOF_SDK (OP_ARA_SDK stays the switch that
# makes the plugin's own shells ARA plug-ins) and ARA Example next to OP_RUST_LIB:
# cargo build --release --lib -p example-ara (libexample_ara.a for the VST3 and the Audio Unit,
# libexample_ara.dylib for the CLAP bundle), or -DOP_ARA_LIB. Without them the proofs are not
# built (and say so). ARA Example has no editor, so, like the stand-ins, they are built without
# OP_EDITOR only.
set(OP_ARA_PROOF_SDK "" CACHE PATH "ARA SDK checkout for the ARA proofs over examples/ara")
set(OP_ARA_LIB "" CACHE FILEPATH "Static library of examples/ara, for the ARA proofs")
if(NOT OP_ARA_LIB)
  get_filename_component(OP_RUST_LIB_DIR "${OP_RUST_LIB}" DIRECTORY)
  set(OP_ARA_LIB "${OP_RUST_LIB_DIR}/libexample_ara.a")
endif()
get_filename_component(OP_ARA_LIB_DIR "${OP_ARA_LIB}" DIRECTORY)
set(OP_ARA_CLAP_LIB "${OP_ARA_LIB_DIR}/libexample_ara.dylib")
if(OP_ARA_PROOF_SDK AND NOT OP_EDITOR AND OP_BUILD_VST3 AND OP_BUILD_AU AND EXISTS "${OP_ARA_LIB}" AND EXISTS "${OP_ARA_CLAP_LIB}")
  if(NOT EXISTS "${OP_ARA_PROOF_SDK}/ARA_Library/PlugIn/ARAPlug.cpp")
    message(FATAL_ERROR "OP_ARA_PROOF_SDK must point at an ARA SDK checkout (ARA_API, ARA_Library)")
  endif()
  message(STATUS "ARA proofs over ${OP_ARA_LIB}")
  set(OP_ARA_PROOF_SOURCES
    ara/ara_glue.cpp
    "${OP_ARA_PROOF_SDK}/ARA_Library/PlugIn/ARAPlug.cpp"
    "${OP_ARA_PROOF_SDK}/ARA_Library/Dispatch/ARAPlugInDispatch.cpp"
    "${OP_ARA_PROOF_SDK}/ARA_Library/Utilities/ARAChannelFormat.cpp"
    "${OP_ARA_PROOF_SDK}/ARA_Library/Utilities/ARAPitchInterpretation.cpp"
    "${OP_ARA_PROOF_SDK}/ARA_Library/Debug/ARADebug.c")
  function(op_ara_proof_vst3 target)
    set(OP_PRODUCT "ARA Example")
    set(OP_BUNDLE_ID "com.opengrid.example.ara")
    configure_file(vst3/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
    add_library(${target} MODULE vst3/OpenPluginVST3.cpp "${OP_VST3_SDK}/public.sdk/source/main/macmain.cpp" ${OP_ARA_PROOF_SOURCES})
    target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_ARA_PROOF_SDK}")
    target_compile_definitions(${target} PRIVATE OP_HAS_ARA=1 OP_ARA_VST3=1 ARA_VALIDATE_API_CALLS=0)
    set_target_properties(${target} PROPERTIES
      OUTPUT_NAME "ARA Example"
      BUNDLE TRUE
      BUNDLE_EXTENSION vst3
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
    target_link_libraries(${target} PRIVATE sdk)
    op_link_rust(${target} "${OP_ARA_LIB}")
  endfunction()
  function(op_ara_proof_au target)
    set(OP_PRODUCT "ARA Example")
    set(OP_BUNDLE_ID "com.opengrid.example.ara")
    set(OP_VERSION "1")
    set(OP_MANUFACTURER "OpenGrid")
    set(OP_AU_SUBTYPE "ExAr")
    set(OP_AU_MANUFACTURER "OpGd")
    set(OP_AU_TYPE "aufx")
    set(OP_AU_EXTRA "<key>tags</key><array><string>ARA</string></array>")
    configure_file(au/Info.plist.in "${CMAKE_BINARY_DIR}/${target}-Info.plist" @ONLY)
    add_library(${target} MODULE au/OpenPluginAU.cpp ${OP_ARA_PROOF_SOURCES})
    op_au_set_type(${target} aufx)
    target_compile_features(${target} PRIVATE cxx_std_23)
    target_include_directories(${target} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_AU_SDK}/include" "${OP_ARA_PROOF_SDK}")
    target_compile_definitions(${target} PRIVATE OP_HAS_ARA=1 ARA_VALIDATE_API_CALLS=0)
    set_target_properties(${target} PROPERTIES
      OUTPUT_NAME "ARA Example"
      BUNDLE TRUE
      BUNDLE_EXTENSION component
      PREFIX ""
      MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/${target}-Info.plist")
    target_link_libraries(${target} PRIVATE openplugin_au_sdk)
    op_link_rust(${target} "${OP_ARA_LIB}")
  endfunction()
  op_ara_proof_vst3(OpenPluginVST3Ara)
  op_ara_proof_au(OpenPluginAUAra)
  # The CLAP bundle: the example's cdylib, with the ARA library in its Resources as
  # scripts/build_plugin.sh lays it out.
  add_library(OpenPluginARAProof SHARED ara/ara_c.cpp ${OP_ARA_PROOF_SOURCES})
  target_include_directories(OpenPluginARAProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${OP_ARA_PROOF_SDK}")
  target_compile_definitions(OpenPluginARAProof PRIVATE OP_HAS_ARA=1 ARA_VALIDATE_API_CALLS=0)
  target_compile_features(OpenPluginARAProof PRIVATE cxx_std_17)
  set_target_properties(OpenPluginARAProof PROPERTIES CXX_VISIBILITY_PRESET hidden C_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
  set(OP_ARA_CLAP_BUNDLE "${CMAKE_BINARY_DIR}/ARA Example.clap")
  add_custom_target(OpenPluginCLAPAra ALL
    COMMAND ${CMAKE_COMMAND} -E make_directory "${OP_ARA_CLAP_BUNDLE}/Contents/MacOS" "${OP_ARA_CLAP_BUNDLE}/Contents/Resources"
    COMMAND ${CMAKE_COMMAND} -E copy "${OP_ARA_CLAP_LIB}" "${OP_ARA_CLAP_BUNDLE}/Contents/MacOS/ARA Example"
    COMMAND ${CMAKE_COMMAND} -E copy "$<TARGET_FILE:OpenPluginARAProof>" "${OP_ARA_CLAP_BUNDLE}/Contents/Resources/libOpenPluginARA.dylib"
    DEPENDS OpenPluginARAProof "${OP_ARA_CLAP_LIB}"
    VERBATIM)
  add_executable(AraProof ara/ara_host.cpp)
  target_include_directories(AraProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/au" "${OP_ARA_PROOF_SDK}")
  target_link_libraries(AraProof PRIVATE sdk "-framework AudioToolbox" "-framework CoreFoundation")
  add_dependencies(AraProof OpenPluginVST3Ara OpenPluginAUAra OpenPluginCLAPAra)
  add_test(NAME ara_vst3_proof COMMAND AraProof vst3 "$<TARGET_BUNDLE_DIR:OpenPluginVST3Ara>")
  add_test(NAME ara_au_proof COMMAND AraProof au "$<TARGET_BUNDLE_DIR:OpenPluginAUAra>")
  add_test(NAME ara_clap_proof COMMAND AraProof clap "${OP_ARA_CLAP_BUNDLE}")
else()
  message(STATUS "ARA proofs not built: they need -DOP_ARA_PROOF_SDK, OP_EDITOR off, the VST3 and Audio Unit shells, and libexample_ara.a and libexample_ara.dylib next to OP_RUST_LIB (cargo build --release --lib -p example-ara)")
endif()

if(OP_BUILD_AAX)
  if(NOT APPLE OR NOT EXISTS "${OP_AAX_SDK}/Interfaces/AAX.h")
    message(FATAL_ERROR "OP_AAX_SDK must point at an existing AAX SDK")
  endif()
  file(GLOB OP_AAX_SDK_CPP CONFIGURE_DEPENDS "${OP_AAX_SDK}/Libs/AAXLibrary/source/*.cpp")
  list(FILTER OP_AAX_SDK_CPP EXCLUDE REGEX "\\.(Win|Windows)\\.cpp$")
  add_library(openplugin_aax_sdk STATIC ${OP_AAX_SDK_CPP} "${OP_AAX_SDK}/Libs/AAXLibrary/source/AAX_CAutoreleasePool.OSX.mm")
  target_include_directories(openplugin_aax_sdk PUBLIC
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF"
    "${OP_AAX_SDK}/Libs/AAXLibrary/include")
  target_compile_definitions(openplugin_aax_sdk PRIVATE UNICODE=1)
  set_target_properties(openplugin_aax_sdk PROPERTIES POSITION_INDEPENDENT_CODE ON)
  configure_file(aax/Info.plist.in "${CMAKE_BINARY_DIR}/aax-Info.plist" @ONLY)
  add_library(OpenPluginAAX MODULE
    aax/OpenPluginAAXDescribe.cpp
    aax/OpenPluginAAXParameters.cpp
    aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp
    aax/OpenPluginAAXGUI.cpp
    "${OP_AAX_SDK}/Interfaces/AAX_Exports.cpp")
  target_include_directories(OpenPluginAAX PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF"
    "${OP_AAX_SDK}/Libs/AAXLibrary/include")
  set_target_properties(OpenPluginAAX PROPERTIES
    OUTPUT_NAME "${OP_PRODUCT}"
    BUNDLE TRUE
    BUNDLE_EXTENSION aaxplugin
    PREFIX ""
    MACOSX_BUNDLE_INFO_PLIST "${CMAKE_BINARY_DIR}/aax-Info.plist")
  target_link_libraries(OpenPluginAAX PRIVATE openplugin_aax_sdk "-framework Cocoa")
  op_link_rust(OpenPluginAAX)
  op_macos_exports(OpenPluginAAX ACFRegisterPlugin ACFRegisterComponent ACFGetClassFactory ACFCanUnloadNow ACFStartup ACFShutdown ACFGetSDKVersion)
  add_custom_command(TARGET OpenPluginAAX POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_BUNDLE_DIR:OpenPluginAAX>/Contents/Resources"
    COMMAND ${CMAKE_COMMAND} -E copy "${OP_AAX_SDK}/LICENSE.txt" "$<TARGET_BUNDLE_DIR:OpenPluginAAX>/Contents/Resources/AAX-SDK-LICENSE.txt")
  if(OP_AAX_AUDIOSUITE)
    target_compile_definitions(OpenPluginAAX PRIVATE OP_AAX_AUDIOSUITE=1)
  endif()
  if(OP_AAX_PAGES)
    # The tool links the plugin, asks it for its parameters and writes the table.
    add_executable(OpenPluginAAXPages aax/pages.cpp)
    target_include_directories(OpenPluginAAXPages PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/aax")
    op_link_rust(OpenPluginAAXPages)
    add_dependencies(OpenPluginAAX OpenPluginAAXPages)
    target_compile_definitions(OpenPluginAAX PRIVATE "OP_AAX_PAGE_TABLE=\"${OP_PRODUCT}Pages.xml\"")
    add_custom_command(TARGET OpenPluginAAX POST_BUILD
      COMMAND OpenPluginAAXPages "$<TARGET_BUNDLE_DIR:OpenPluginAAX>/Contents/Resources/${OP_PRODUCT}Pages.xml")
  endif()
  # Last post-build step: sign again (ad hoc) after the licence and page table
  # changed the bundle. A release build re-signs with PACE and a Developer ID.
  add_custom_command(TARGET OpenPluginAAX POST_BUILD
    COMMAND codesign --force --sign - "$<TARGET_BUNDLE_DIR:OpenPluginAAX>")
  add_executable(AAXProof aax/host_process.cpp aax/OpenPluginAAXProcess.cpp)
  target_include_directories(AAXProof PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF")
  target_link_libraries(AAXProof PRIVATE openplugin_aax_sdk)
  op_link_rust(AAXProof)
  # State chunk proof: the shell's real AAX_CEffectParameters, no controller.
  add_executable(AAXStateProof aax/host_state.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
  target_include_directories(AAXStateProof PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF"
    "${OP_AAX_SDK}/Libs/AAXLibrary/include")
  target_link_libraries(AAXStateProof PRIVATE openplugin_aax_sdk)
  op_link_rust(AAXStateProof)
  # Allocation proof: replaces operator new and hooks malloc, so it stays a separate binary.
  add_executable(AAXAllocProof aax/host_alloc.cpp aax/OpenPluginAAXProcess.cpp)
  target_include_directories(AAXAllocProof PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF")
  op_link_rust(AAXAllocProof)
  # Stand-in ABI proofs (aax/proof_stub.cpp, no Rust library): the SDK example reports
  # no latency and has two parameters, so these show the delayed bypass and a large
  # packet. AAXBypassProof: 1 parameter, 37 samples of latency, the process callback.
  # AAXParamsProof: 200 parameters through the real AAX_CEffectParameters and chunk.
  # AAXAllocLatencyProof: aax_alloc_proof over the 200-parameter stub, so the delay
  # line, the crossfade and a large packet run while the allocation counters are armed.
  set(OP_AAX_PROOF_INCLUDES
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF"
    "${OP_AAX_SDK}/Libs/AAXLibrary/include")
  add_executable(AAXBypassProof aax/host_bypass.cpp aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXBypassProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXBypassProof PRIVATE OP_STUB_PARAMS=1 OP_STUB_LATENCY=37)
  add_executable(AAXParamsProof aax/host_params.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXParamsProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXParamsProof PRIVATE OP_STUB_PARAMS=200 OP_STUB_LATENCY=37)
  target_link_libraries(AAXParamsProof PRIVATE openplugin_aax_sdk)
  # AAXStateBlobProof: the AAX state chunk (version 2) carrying a plugin-owned chunk through
  # op_shell_save_state/op_shell_load_state, over the 3-parameter stub.
  add_executable(AAXStateBlobProof aax/host_state_blob.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXStateBlobProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXStateBlobProof PRIVATE OP_STUB_PARAMS=3 OP_STUB_LATENCY=37)
  target_link_libraries(AAXStateBlobProof PRIVATE openplugin_aax_sdk)
  add_executable(AAXAllocLatencyProof aax/host_alloc.cpp aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXAllocLatencyProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXAllocLatencyProof PRIVATE OP_STUB_PARAMS=200 OP_STUB_LATENCY=37)
  # ABI 2 proofs over the same stand-in (OP_STUB_PARAMS=1, no latency), whose layouts, kind and note
  # ports a proof sets at run time. AAXEventsProof drives the process callback with a fake MIDI node
  # and transport: MIDI in and out at sample offsets, parameter events, transport, sidechain, stems
  # in Pro Tools' order. AAXDescribeProof runs GetEffectDescriptions against a recording collection
  # (components, stems, MIDI nodes, sidechain, categories, ABI check) and the offline notification;
  # AAXDescribeAudioSuiteProof is the same with OP_AAX_AUDIOSUITE.
  add_executable(AAXEventsProof aax/host_events.cpp aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXEventsProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXEventsProof PRIVATE OP_STUB_PARAMS=1 OP_STUB_LATENCY=0)
  target_link_libraries(AAXEventsProof PRIVATE openplugin_aax_sdk)
  foreach(proof AAXDescribeProof AAXDescribeAudioSuiteProof)
    add_executable(${proof} aax/host_describe.cpp aax/OpenPluginAAXDescribe.cpp aax/OpenPluginAAXParameters.cpp
      aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
    target_include_directories(${proof} PRIVATE ${OP_AAX_PROOF_INCLUDES})
    target_compile_definitions(${proof} PRIVATE OP_STUB_PARAMS=1 OP_STUB_LATENCY=0)
    target_link_libraries(${proof} PRIVATE openplugin_aax_sdk)
  endforeach()
  target_compile_definitions(AAXDescribeAudioSuiteProof PRIVATE OP_AAX_AUDIOSUITE=1)
  # AAXTextProof: the plugin's own parameter text through the real AAX_CEffectParameters, over the
  # example (Gain, Warm). AAXTextStubProof: the same over a stand-in ABI with a choice, a toggle and
  # multi-byte text (OP_STUB_TEXT in aax/proof_stub.cpp).
  add_executable(AAXTextProof aax/host_text.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
  target_include_directories(AAXTextProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_link_libraries(AAXTextProof PRIVATE openplugin_aax_sdk)
  op_link_rust(AAXTextProof)
  add_executable(AAXTextStubProof aax/host_text.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXTextStubProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXTextStubProof PRIVATE OP_STUB_PARAMS=4 OP_STUB_LATENCY=0 OP_STUB_TEXT=1 OP_TEXT_STUB=1)
  target_link_libraries(AAXTextStubProof PRIVATE openplugin_aax_sdk)
  # Channel order proof: the process callback over Role Tags, every layout from mono to 9.1.6.
  if(OP_ROLE_PROOFS)
    add_executable(AAXRolesProof aax/host_roles.cpp aax/OpenPluginAAXProcess.cpp)
    target_include_directories(AAXRolesProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
    target_link_libraries(AAXRolesProof PRIVATE openplugin_aax_sdk)
    op_link_rust(AAXRolesProof "${OP_ROLE_LIB}")
    add_test(NAME aax_roles_proof COMMAND AAXRolesProof)
  endif()
  # Several buses (ABI 15): description and process callback (aax/host_buses.cpp), one executable per
  # library: Drum Outs, Two Keys (refused), the example without a list, and the stand-in.
  add_executable(AAXBusesStubProof aax/host_buses.cpp aax/OpenPluginAAXDescribe.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXBusesStubProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXBusesStubProof PRIVATE OP_STUB_PARAMS=1 OP_STUB_LATENCY=0)
  target_link_libraries(AAXBusesStubProof PRIVATE openplugin_aax_sdk)
  add_test(NAME aax_buses_stub_proof COMMAND AAXBusesStubProof stub)
  if(OP_BUSES_PROOFS)
    foreach(buses_case "drums|${OP_AUX_LIB}" "keys|${OP_KEYS_LIB}" "plain|${OP_RUST_LIB}")
      string(REPLACE "|" ";" buses_case "${buses_case}")
      list(GET buses_case 0 buses_tag)
      list(GET buses_case 1 buses_lib)
      add_executable(AAXBusesProof_${buses_tag} aax/host_buses.cpp aax/OpenPluginAAXDescribe.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
      target_include_directories(AAXBusesProof_${buses_tag} PRIVATE ${OP_AAX_PROOF_INCLUDES})
      target_link_libraries(AAXBusesProof_${buses_tag} PRIVATE openplugin_aax_sdk)
      op_link_rust(AAXBusesProof_${buses_tag} "${buses_lib}")
      add_test(NAME aax_buses_${buses_tag}_proof COMMAND AAXBusesProof_${buses_tag} ${buses_tag})
    endforeach()
  endif()
  # Session data (ABI 12): the data model and the process callback over examples/session_data.
  if(OP_SESSION_PROOFS)
    add_executable(AAXSessionProof aax/host_session.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
    target_include_directories(AAXSessionProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
    target_link_libraries(AAXSessionProof PRIVATE openplugin_aax_sdk)
    op_link_rust(AAXSessionProof "${OP_SESSION_LIB}")
    add_test(NAME aax_session_data_proof COMMAND AAXSessionProof)
  endif()
  # A previous plug-in's chunk (ABI 10, road map 1.1 task 2): the data model and the process
  # callback over examples/foreign_state.
  if(OP_FOREIGN_PROOFS)
    add_executable(AAXForeignProof aax/host_foreign.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
    target_include_directories(AAXForeignProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
    target_link_libraries(AAXForeignProof PRIVATE openplugin_aax_sdk)
    op_link_rust(AAXForeignProof "${OP_FOREIGN_LIB}")
    add_test(NAME aax_foreign_state_proof COMMAND AAXForeignProof)
  endif()
  # AAXChangesProof: telling the host about changes (shell ABI 6) through the real data model's
  # TimerWakeup, with a fake AAX_IController recording SetSignalLatency and ParameterNameChanged.
  add_executable(AAXChangesProof aax/host_changes.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXChangesProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXChangesProof PRIVATE OP_STUB_PARAMS=3 OP_STUB_LATENCY=0)
  target_link_libraries(AAXChangesProof PRIVATE openplugin_aax_sdk)
  # AAXStartProof: the first block of an instance whose chunk or values come after EffectInit, through
  # the data model's real Initialize over a host with a controller and an automation delegate.
  add_executable(AAXStartProof aax/host_start.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXStartProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXStartProof PRIVATE OP_STUB_PARAMS=3 OP_STUB_LATENCY=0)
  target_link_libraries(AAXStartProof PRIVATE openplugin_aax_sdk)
  # AAXTrackProof: the host's track (AAX_eNotificationEvent_TrackNameChanged) through the real data
  # model over the stand-in, which records op_shell_set_track_info. With OP_EDITOR the shell's real
  # AAX_CEffectGUI runs over a recording editor (include/stub_editor.h), so the proof reads back what
  # the editor was told too.
  add_executable(AAXTrackProof aax/host_track.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp
    aax/OpenPluginAAXProcess.cpp aax/proof_stub.cpp)
  target_include_directories(AAXTrackProof PRIVATE ${OP_AAX_PROOF_INCLUDES})
  target_compile_definitions(AAXTrackProof PRIVATE OP_STUB_PARAMS=1 OP_STUB_LATENCY=0)
  target_link_libraries(AAXTrackProof PRIVATE openplugin_aax_sdk "-framework CoreFoundation")
  if(OP_EDITOR)
    target_sources(AAXTrackProof PRIVATE aax/OpenPluginAAXGUI.cpp)
  endif()
  add_executable(AAXBundleProof aax/host_bundle.cpp)
  target_link_libraries(AAXBundleProof PRIVATE "-framework CoreFoundation")
  add_dependencies(AAXBundleProof OpenPluginAAX)
  # Parameter groups in the page table: the page table writer (aax/pages.cpp, without its main)
  # over the real plugin, read back. Built whether or not OP_AAX_PAGES writes a table into the bundle.
  # The three ABI gates (main, state table, page table) accept the same libraries: a stand-in
  # library reports an older, the same and a newer ABI to the real state and page code.
  add_executable(AAXAbiGatesProof aax/abi_gates.cpp aax/OpenPluginAAXState.cpp aax/pages.cpp)
  target_include_directories(AAXAbiGatesProof PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/aax"
    "${OP_AAX_SDK}/Interfaces"
    "${OP_AAX_SDK}/Interfaces/ACF"
    "${OP_AAX_SDK}/Libs/AAXLibrary/include")
  target_compile_definitions(AAXAbiGatesProof PRIVATE OP_AAX_PAGES_NO_MAIN=1)
  add_test(NAME aax_abi_gates_proof COMMAND AAXAbiGatesProof "${CMAKE_BINARY_DIR}/aax-abi-gates.xml")
  add_executable(AAXPagesProof aax/host_pages.cpp aax/pages.cpp)
  target_include_directories(AAXPagesProof PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/include" "${CMAKE_CURRENT_SOURCE_DIR}/aax")
  target_compile_definitions(AAXPagesProof PRIVATE OP_AAX_PAGES_NO_MAIN=1)
  op_link_rust(AAXPagesProof)
  # Identity pinning proof (ABI 8): aax/host_identity.cpp once per build of Pinned, run as
  # two processes by aax/identity_proof.cmake: a project saved with one pinned build opens
  # in the reordered one; the builds without pins are the negative control.
  if(OP_IDENTITY_PROOFS)
    function(op_aax_identity_build build label target)
      add_executable(${target} aax/host_identity.cpp aax/OpenPluginAAXParameters.cpp aax/OpenPluginAAXState.cpp aax/OpenPluginAAXProcess.cpp)
      target_include_directories(${target} PRIVATE
        "${CMAKE_CURRENT_SOURCE_DIR}/include"
        "${CMAKE_CURRENT_SOURCE_DIR}/aax"
        "${OP_AAX_SDK}/Interfaces"
        "${OP_AAX_SDK}/Interfaces/ACF"
        "${OP_AAX_SDK}/Libs/AAXLibrary/include")
      target_compile_definitions(${target} PRIVATE "OP_IDENTITY_BUILD=\"${label}\"")
      target_link_libraries(${target} PRIVATE openplugin_aax_sdk)
      op_link_rust(${target} "${OP_IDENTITY_LIB_${build}}")
    endfunction()
    op_aax_identity_build(a "Pinned A" AAXIdentityPinnedA)
    op_aax_identity_build(b "Pinned B" AAXIdentityPinnedB)
    op_aax_identity_build(plain_a "Plain A" AAXIdentityPlainA)
    op_aax_identity_build(plain_b "Plain B" AAXIdentityPlainB)
    add_test(NAME aax_identity_proof COMMAND ${CMAKE_COMMAND}
      "-DPINNED_A=$<TARGET_FILE:AAXIdentityPinnedA>" "-DPINNED_B=$<TARGET_FILE:AAXIdentityPinnedB>"
      "-DPLAIN_A=$<TARGET_FILE:AAXIdentityPlainA>" "-DPLAIN_B=$<TARGET_FILE:AAXIdentityPlainB>"
      "-DWORK=${CMAKE_BINARY_DIR}/aax-identity-proof"
      -P "${CMAKE_CURRENT_SOURCE_DIR}/aax/identity_proof.cmake")
  endif()
  add_test(NAME aax_pages_proof COMMAND AAXPagesProof "${CMAKE_BINARY_DIR}/aax-pages-proof.xml")
  add_test(NAME aax_text_proof COMMAND AAXTextProof)
  add_test(NAME aax_text_stub_proof COMMAND AAXTextStubProof)
  add_test(NAME aax_process_proof COMMAND AAXProof)
  add_test(NAME aax_state_proof COMMAND AAXStateProof)
  add_test(NAME aax_alloc_proof COMMAND AAXAllocProof)
  add_test(NAME aax_bypass_proof COMMAND AAXBypassProof)
  add_test(NAME aax_params_proof COMMAND AAXParamsProof)
  add_test(NAME aax_state_blob_proof COMMAND AAXStateBlobProof)
  add_test(NAME aax_alloc_latency_proof COMMAND AAXAllocLatencyProof)
  add_test(NAME aax_events_proof COMMAND AAXEventsProof)
  add_test(NAME aax_describe_proof COMMAND AAXDescribeProof)
  add_test(NAME aax_describe_audiosuite_proof COMMAND AAXDescribeAudioSuiteProof)
  add_test(NAME aax_changes_proof COMMAND AAXChangesProof)
  add_test(NAME aax_start_proof COMMAND AAXStartProof)
  add_test(NAME aax_track_proof COMMAND AAXTrackProof)
  add_test(NAME aax_bundle_proof COMMAND AAXBundleProof "$<TARGET_BUNDLE_DIR:OpenPluginAAX>")
endif()

# Format parity hosts and negative-control shells (docs/FORMAT_PARITY.md). Test builds only.
option(OP_FORMAT_PARITY "Build the format parity hosts from scripts/format_parity" OFF)
if(OP_FORMAT_PARITY)
  include("${CMAKE_CURRENT_LIST_DIR}/../scripts/format_parity/parity.cmake")
endif()
