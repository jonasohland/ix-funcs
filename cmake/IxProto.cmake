find_program(IX_CODEGEN ix-codegen REQUIRED)
# ix-codegen starts it.
find_program(CLANG_FORMAT clang-format REQUIRED)

# ix_add_proto(<target> <directory> <file>...)
#
# Generates the C headers for .proto files. The file names are relative to the directory.
# Libraries that link to the target can include the headers.
function(ix_add_proto target directory)
    cmake_path(ABSOLUTE_PATH directory)
    set(output ${CMAKE_CURRENT_BINARY_DIR}/proto)
    file(GLOB_RECURSE imports CONFIGURE_DEPENDS ${PROJECT_SOURCE_DIR}/proto/*.proto)

    set(headers)
    foreach(proto IN LISTS ARGN)
        string(REGEX REPLACE "\\.proto$" ".native.h" header ${proto})
        add_custom_command(
            OUTPUT ${output}/${header}
            COMMAND ${IX_CODEGEN} --out ${output} --include ${directory} --include ${PROJECT_SOURCE_DIR}/proto ${proto}
            DEPENDS ${IX_CODEGEN} ${PROJECT_SOURCE_DIR}/.clang-format ${directory}/${proto} ${imports}
            VERBATIM
        )
        list(APPEND headers ${output}/${header})
    endforeach()

    add_custom_target(${target}_headers DEPENDS ${headers})
    add_library(${target} INTERFACE)
    add_dependencies(${target} ${target}_headers)
    target_include_directories(${target} INTERFACE ${output})
endfunction()
