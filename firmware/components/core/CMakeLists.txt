# Pure C11, no ESP-IDF dependencies; also built and tested on the host (test_host).
idf_component_register(SRCS "hex.c" "token.c" "mac.c" "nonce.c" "trial.c" "crash.c" "wifi.c" "line.c"
                            "boot.c" "command.c" "auth.c" "image.c"
                       INCLUDE_DIRS "include")
target_compile_options(${COMPONENT_LIB} PRIVATE -Wall -Wextra -Werror)
