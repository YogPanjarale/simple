cmake_minimum_required(VERSION 3.16)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(panic)
# The ELF is committed next to the image: line numbers only for our own code
# (and FreeRTOS, whose assembler directives need debug information).
idf_build_get_property(names BUILD_COMPONENTS)
foreach(name ${names})
    idf_component_get_property(lib ${name} COMPONENT_LIB)
    get_target_property(type ${lib} TYPE)
    if(NOT name MATCHES "^(main|freertos)$" AND NOT type STREQUAL "INTERFACE_LIBRARY")
        target_compile_options(${lib} PRIVATE -g0)
    endif()
endforeach()
