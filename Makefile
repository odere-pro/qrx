# qrx shortcuts. `make help` lists them.

CARGO   ?= cargo
QRX     := target/release/qrx
# Sample to use: a file or folder inside samples/, or `all` for the whole of it.
S       ?= project
# Channel profile for `make demo`: clean, lossy or camera.
PROFILE ?= camera
# Live sender: QR version (auto or 3..40) and frames per second.
V       ?= auto
FPS     ?= 10
# Live receiver: camera, camera:N, iphone, or video:<file>.
SRC     ?= camera
# Self-test reader: empty for the main screen, or camera:N.
SCREEN  ?=
OUT     := out

ifeq ($(S),all)
SAMPLE := samples
NAME   := samples
else
SAMPLE := samples/$(S)
NAME   := $(notdir $(patsubst %/,%,$(S)))
endif

.PHONY: help build test synthetic e2e check samples demo selftest live-send live-recv cameras clean

help:
	@echo "make build              build the release binary ($(QRX))"
	@echo "make test               unit tests"
	@echo "make synthetic          in-memory tests: pack, frame sequence, read back, compare"
	@echo "make e2e                end-to-end tests: every sample through clean, lossy and camera channels"
	@echo "make check              test + synthetic + e2e"
	@echo "make samples            regenerate samples/"
	@echo "make demo S=project     camera-free round trip of one sample, then verify (PROFILE=$(PROFILE))"
	@echo "make selftest S=docs [V=10 FPS=8]        one terminal: show a sample here, read it back from the screen, compare"
	@echo "make live-send S=project [V=15 FPS=8]    show a sample as QR frames in this terminal"
	@echo "make live-recv S=project [SRC=camera:1]  receive, then verify against the local copy of the sample"
	@echo "make cameras            list cameras and screens"
	@echo "S is a path inside samples/, or 'all'. See docs/live-test.md."

build:
	$(CARGO) build --release

test:
	$(CARGO) test --lib --bins

synthetic:
	$(CARGO) test --test synthetic

e2e:
	$(CARGO) test --test e2e

check: test synthetic e2e

samples:
	$(CARGO) run --example gen-samples

# send -> frame images -> simulated channel -> recv -> verify, no camera needed.
demo: build
	rm -rf "$(OUT)/demo"
	$(QRX) send "$(SAMPLE)" --frames-out "$(OUT)/demo/frames" --px 8 --overhead 1.6
	$(QRX) sim "$(OUT)/demo/frames" "$(OUT)/demo/seen" --profile $(PROFILE)
	$(QRX) recv -o "$(OUT)/demo/received" --source "images:$(OUT)/demo/seen"
	$(QRX) verify "$(SAMPLE)" "$(OUT)/demo/received/$(NAME)"

# One machine, one terminal: the sender draws here, the screen is read back, the result is compared.
selftest: build
	$(QRX) selftest "$(SAMPLE)" --qr-version $(V) --fps $(FPS) $(if $(SCREEN),--source "$(SCREEN)")

live-send: build
	$(QRX) send "$(SAMPLE)" --qr-version $(V) --fps $(FPS)

live-recv: build
	rm -rf "$(OUT)/live"
	$(QRX) recv -o "$(OUT)/live" --source "$(SRC)"
	$(QRX) verify "$(SAMPLE)" "$(OUT)/live/$(NAME)"

cameras: build
	$(QRX) recv --list-cameras

clean:
	$(CARGO) clean
	rm -rf "$(OUT)/demo" "$(OUT)/live"
