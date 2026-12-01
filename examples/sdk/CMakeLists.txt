cmake_minimum_required(VERSION 3.16)
project(TerraBoundConsumer LANGUAGES C CXX)
set(TERRABOUND_ROOT "${CMAKE_CURRENT_LIST_DIR}/../.." CACHE PATH "TerraBound workspace root or unpacked release directory")

# Locate terrabound.h across release bundles and source checkouts
find_path(TERRABOUND_INCLUDE_DIR
  NAMES terrabound.h
  PATHS
    "${TERRABOUND_ROOT}"
    "${TERRABOUND_ROOT}/include"
    "${TERRABOUND_ROOT}/crates/terrabound-ffi/include"
  NO_DEFAULT_PATH
  REQUIRED
)

add_library(terrabound SHARED IMPORTED)
if(WIN32)
  find_file(TERRABOUND_DLL
    NAMES terrabound_ffi.dll
    PATHS "${TERRABOUND_ROOT}/bin" "${TERRABOUND_ROOT}/target/release" "${TERRABOUND_ROOT}/target/debug"
    NO_DEFAULT_PATH
    REQUIRED
  )
  find_file(TERRABOUND_IMPLIB
    NAMES terrabound_ffi.dll.lib
    PATHS "${TERRABOUND_ROOT}/bin" "${TERRABOUND_ROOT}/lib" "${TERRABOUND_ROOT}/target/release" "${TERRABOUND_ROOT}/target/debug"
    NO_DEFAULT_PATH
    REQUIRED
  )
  set_target_properties(terrabound PROPERTIES
    IMPORTED_LOCATION "${TERRABOUND_DLL}"
    IMPORTED_IMPLIB "${TERRABOUND_IMPLIB}")
elseif(APPLE)
  find_file(TERRABOUND_DYLIB
    NAMES libterrabound_ffi.dylib
    PATHS "${TERRABOUND_ROOT}/bin" "${TERRABOUND_ROOT}/lib" "${TERRABOUND_ROOT}/target/release" "${TERRABOUND_ROOT}/target/debug"
    NO_DEFAULT_PATH
    REQUIRED
  )
  set_target_properties(terrabound PROPERTIES IMPORTED_LOCATION "${TERRABOUND_DYLIB}")
else()
  find_file(TERRABOUND_SO
    NAMES libterrabound_ffi.so
    PATHS "${TERRABOUND_ROOT}/bin" "${TERRABOUND_ROOT}/lib" "${TERRABOUND_ROOT}/target/release" "${TERRABOUND_ROOT}/target/debug"
    NO_DEFAULT_PATH
    REQUIRED
  )
  set_target_properties(terrabound PROPERTIES
    IMPORTED_LOCATION "${TERRABOUND_SO}"
    IMPORTED_NO_SONAME TRUE)
endif()

set_target_properties(terrabound PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${TERRABOUND_INCLUDE_DIR}")
add_executable(sdk_example sdk_example.c)
target_link_libraries(sdk_example PRIVATE terrabound)
set_property(TARGET sdk_example PROPERTY C_STANDARD 99)
if(WIN32)
  add_custom_command(TARGET sdk_example POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
    "${TERRABOUND_DLL}" "$<TARGET_FILE_DIR:sdk_example>")
else()
  get_filename_component(TERRABOUND_LIB_DIR "${TERRABOUND_INCLUDE_DIR}" DIRECTORY)
  if(APPLE)
    get_filename_component(TERRABOUND_RPATH "${TERRABOUND_DYLIB}" DIRECTORY)
  else()
    get_filename_component(TERRABOUND_RPATH "${TERRABOUND_SO}" DIRECTORY)
  endif()
  set_target_properties(sdk_example PROPERTIES BUILD_RPATH "${TERRABOUND_RPATH}")
endif()
