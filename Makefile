BIN := target/release/shedwatch
CONF_DIR := /etc/shedwatch

.PHONY: web build test install uninstall

web:
	cd web && npm ci && npm run build

build: web
	cargo build --release

test:
	cargo test
	cd web && npm test

# Run `make build` as your normal user first; install does not build (it runs as root).
install:
	@test -x $(BIN) || { echo "$(BIN) missing: run 'make build' as your normal user first"; exit 1; }
	id shedwatch >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin --groups dialout shedwatch
	install -m 0755 $(BIN) /usr/local/bin/shedwatch
	install -m 0644 deploy/shedwatch.service /etc/systemd/system/shedwatch.service
	install -m 0644 deploy/99-shedwatch.rules /etc/udev/rules.d/99-shedwatch.rules
	install -d -m 0755 $(CONF_DIR)
	test -e $(CONF_DIR)/config.toml || test -e /etc/sunsynk-monitor/config.toml || install -m 0640 -o root -g shedwatch deploy/config.example.toml $(CONF_DIR)/config.toml
	udevadm control --reload-rules && udevadm trigger --subsystem-match=tty
	# existing installs: make the data folder private (new files get UMask=0077)
	-test -d /var/lib/shedwatch && chmod 0700 /var/lib/shedwatch
	systemctl daemon-reload
	@echo "Installed. Edit $(CONF_DIR)/config.toml, then: systemctl enable --now shedwatch"

# Keeps the config and the database.
uninstall:
	-systemctl disable --now shedwatch
	rm -f /etc/systemd/system/shedwatch.service /usr/local/bin/shedwatch /etc/udev/rules.d/99-shedwatch.rules
	systemctl daemon-reload
	udevadm control --reload-rules
	@echo "Kept $(CONF_DIR) and /var/lib/shedwatch"
