.DEFAULT_GOAL := all
PACKAGE := rpt-advanced-phone-gateway
PACKAGE_VERSION ?= 0.1.0-alpha2
SOURCE := $(PACKAGE)-$(PACKAGE_VERSION)
MULTIARCH := $(shell dpkg-architecture -qDEB_HOST_MULTIARCH)
CARGO_TARGET_DIR ?= $(CURDIR)/target
export CARGO_TARGET_DIR
export RUSTFLAGS ?= -Dwarnings
export RUSTDOCFLAGS ?= -Dwarnings
export RUST_TEST_THREADS := 1
export PYTHONDONTWRITEBYTECODE := 1
COVERAGE_TOOLCHAIN ?= nightly-2025-06-24

# On a normal Debian build use installed packages. Shared CI extracts the
# signed SDK into its workspace and never installs a competing controller.
ifneq ($(RPTADV_QUALITY_IMAGE),)
export SDK ?= $(CURDIR)/build/sdk
endif
ifneq ($(SDK),)
SDK_STAMP := $(SDK)/.ready
export RPTADV_PHONE_INCLUDE := $(SDK)/usr/include
export RPTADV_IAX2_INCLUDE := $(RPTADV_PHONE_INCLUDE)/rptadv_iax2
export RPTADV_CODEC_INCLUDE := $(RPTADV_PHONE_INCLUDE)/rptadv-codec
export URP_PRODUCT_INCLUDE := $(RPTADV_PHONE_INCLUDE)
export RPT_ADVANCED_LIBDIR := $(SDK)/usr/lib/$(MULTIARCH)/rpt_advanced
export RPTADV_SIP_TEST_PROVIDER ?= $(SDK)/usr/lib/$(MULTIARCH)/librptadv_sip_adapter.so.2
export RPTADV_GATEWAY_PCM_INCLUDE ?= $(SDK)/usr/include
export LD_LIBRARY_PATH := $(RPT_ADVANCED_LIBDIR):$(SDK)/usr/lib/$(MULTIARCH):$(SDK)/usr/lib$(if $(LD_LIBRARY_PATH),:$(LD_LIBRARY_PATH))
SDK_PROFILE := -Ppkg.rpt-advanced-phone-gateway.sdk
$(SDK_STAMP):
	python3 tools/providers.py "$(SDK)"
else
export RPT_ADVANCED_LIBDIR ?= /usr/lib/$(MULTIARCH)/rpt_advanced
export RPTADV_SIP_TEST_PROVIDER ?= /usr/lib/$(MULTIARCH)/librptadv_sip_adapter.so.2
export RPTADV_GATEWAY_PCM_INCLUDE ?= /usr/include
endif

.PHONY: all quality lint static-analysis docs test coverage install install-check platform-verify debian-package-check dist clean
all: $(SDK_STAMP)
	cargo build --locked --release -p $(PACKAGE)

quality: lint static-analysis docs

lint:
	cargo fmt --all -- --check
	ruff check tests tools rust/private-phone-host/tests/support
	ruff format --check tests tools rust/private-phone-host/tests/support
	shellcheck tests/*.sh containers/quality-entrypoint.sh
	python3 tests/test_coverage_export.py

static-analysis: $(SDK_STAMP)
	cargo clippy --workspace --locked --all-targets -- -D warnings

docs: $(SDK_STAMP)
	mkdir -p build
	doxygen Doxyfile
	cargo doc --workspace --no-deps --locked

test: $(SDK_STAMP)
	cargo test --locked --workspace --all-targets --no-fail-fast

coverage: $(SDK_STAMP)
	mkdir -p build/coverage
	set -eu; export RUSTUP_TOOLCHAIN=$(COVERAGE_TOOLCHAIN); \
		export CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))/llvm-cov-target"; \
		eval "$$(cargo llvm-cov show-env --branch --export-prefix)"; \
		cargo llvm-cov clean --workspace; \
		cargo test --locked --workspace --all-targets --no-fail-fast; \
		python3 tests/export_rust_coverage.py cargo llvm-cov report \
		  --ignore-filename-regex '(/tests[/.]|_tests\.rs$$|/build\.rs$$)' \
		  --json --output-path build/coverage/rust.json
	python3 tests/coverage_gate.py build/coverage/rust.json

install: all
	install -Dm755 "$(CARGO_TARGET_DIR)/release/$(PACKAGE)" "$(DESTDIR)/usr/libexec/$(PACKAGE)"
	install -Dm644 systemd/$(PACKAGE).socket "$(DESTDIR)/usr/lib/systemd/system/$(PACKAGE).socket"
	sed 's|@MULTIARCH@|$(MULTIARCH)|g' systemd/$(PACKAGE)@.service >"$(DESTDIR)/usr/lib/systemd/system/$(PACKAGE)@.service"
	chmod 0644 "$(DESTDIR)/usr/lib/systemd/system/$(PACKAGE)@.service"
	install -Dm644 sysusers/$(PACKAGE).conf "$(DESTDIR)/usr/lib/sysusers.d/$(PACKAGE).conf"
	install -Dm644 tmpfiles/$(PACKAGE).conf "$(DESTDIR)/usr/lib/tmpfiles.d/$(PACKAGE).conf"

install-check: all
	+set -eu; stage=$$(mktemp -d); trap 'rm -rf "$$stage"' EXIT; \
		$(MAKE) DESTDIR="$$stage" install; sh tests/installed.sh "$$stage"

dist:
	mkdir -p build
	tar --exclude=__pycache__ --transform 's,^,$(SOURCE)/,' -czf build/$(SOURCE).tar.gz \
		AGENTS.md QUALITY.md COPYING Cargo.toml Cargo.lock rust-toolchain.toml README.md \
		Makefile Doxyfile .github containers src rust tests tools systemd sysusers tmpfiles debian

debian-package-check: dist $(SDK_STAMP)
	mkdir -p build/debian-source
	+set -eu; stage=$$(mktemp -d); trap 'rm -rf "$$stage"' EXIT; \
		tar -xzf build/$(SOURCE).tar.gz -C "$$stage"; \
		find "$$stage/$(SOURCE)/debian" -type f -exec chmod 0644 {} +; \
		chmod 0755 "$$stage/$(SOURCE)/debian/rules"; \
		(cd "$$stage/$(SOURCE)" && DEB_BUILD_OPTIONS="$${DEB_BUILD_OPTIONS:+$$DEB_BUILD_OPTIONS }nocheck" dpkg-buildpackage -us -uc -b $(SDK_PROFILE)); \
		cp "$$stage"/*.deb build/debian-source/
	sh tests/package-check.sh build/debian-source/$(PACKAGE)_*.deb

# Shared CI runs coverage separately on AMD64. Do not rerun those same tests here.
ifeq ($(strip $(RPTADV_QUALITY_IMAGE)),)
platform-verify: test
else ifneq ($(shell dpkg --print-architecture),amd64)
platform-verify: test
endif
platform-verify: debian-package-check

clean:
	cargo clean --target-dir "$(CURDIR)/target"
