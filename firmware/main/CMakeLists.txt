idf_component_register(SRCS "main.c"
                       PRIV_REQUIRES app_update esp_app_format esp_partition core)

# Nothing calls the update code yet, so the linker would drop it along with the
# signature check and public key. Remove once the firmware handles updates.
target_link_libraries(${COMPONENT_LIB} INTERFACE "-u esp_ota_end")
