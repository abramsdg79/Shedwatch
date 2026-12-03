idf_component_register(SRCS "main.c" "wifi.c" "console.c" "http_api.c" "ota.c" "trial_task.c" "nvs_store.c"
                       PRIV_REQUIRES app_update bootloader_support core esp_app_format esp_driver_uart esp_event
                                     esp_http_server esp_hw_support esp_netif esp_partition esp_system esp_timer spi_flash
                                     esp_wifi lwip mbedtls nvs_flash)

# http_api.c reads ESP-IDF's own request structure to find headers sent twice.
idf_component_get_property(httpd_dir esp_http_server COMPONENT_DIR)
target_include_directories(${COMPONENT_LIB} PRIVATE ${httpd_dir}/src ${httpd_dir}/src/util ${httpd_dir}/src/port/esp32)

# The git commit, set by build.py; only a label shown in /status.
if(NOT DEFINED SW_GIT)
    set(SW_GIT "unknown")
endif()
set_source_files_properties("http_api.c" PROPERTIES COMPILE_DEFINITIONS "SW_GIT=\"${SW_GIT}\"")
