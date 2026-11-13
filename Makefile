BIN := target/release/sunsynk-monitor
CONF_DIR := /etc/sunsynk-monitor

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
	id sunsynk >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin --groups dialout sunsynk
	install -m 0755 $(BIN) /usr/local/bin/sunsynk-monitor
	install -m 0644 deploy/sunsynk-monitor.service /etc/systemd/system/sunsynk-monitor.service
	install -m 0644 deploy/99-sunsynk.rules /etc/udev/rules.d/99-sunsynk.rules
	install -d -m 0755 $(CONF_DIR)
	test -e $(CONF_DIR)/config.toml || install -m 0640 -o root -g sunsynk deploy/config.example.toml $(CONF_DIR)/config.toml
	udevadm control --reload-rules && udevadm trigger --subsystem-match=tty
	systemctl daemon-reload
	@echo "Installed. Edit $(CONF_DIR)/config.toml, then: systemctl enable --now sunsynk-monitor"

# Keeps the config and the database.
uninstall:
	-systemctl disable --now sunsynk-monitor
	rm -f /etc/systemd/system/sunsynk-monitor.service /usr/local/bin/sunsynk-monitor /etc/udev/rules.d/99-sunsynk.rules
	systemctl daemon-reload
	udevadm control --reload-rules
	@echo "Kept $(CONF_DIR) and /var/lib/sunsynk-monitor"
