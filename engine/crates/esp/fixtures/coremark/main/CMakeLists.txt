# COREMARK is the folder with the unchanged sources of github.com/eembc/coremark.
set(cm $ENV{COREMARK})
idf_component_register(SRCS main.c ${cm}/core_main.c ${cm}/core_list_join.c ${cm}/core_matrix.c ${cm}/core_state.c ${cm}/core_util.c
    INCLUDE_DIRS . ${cm} REQUIRES esp_timer)
target_compile_options(${COMPONENT_LIB} PRIVATE -O3 -fjump-tables -ftree-switch-conversion -Wno-format -Wno-strict-prototypes)
target_compile_definitions(${COMPONENT_LIB} PRIVATE PERFORMANCE_RUN=1 ITERATIONS=1000 FLAGS_STR="-O3")
