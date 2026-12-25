.PHONY: check ci integration chart delivery

check:
	python3 -IB tools/check.py

ci: check chart integration

chart:
	deploy/verify.sh
	KUBECONFORM_SCHEMA_FILE="$(if $(KUBECONFORM_SCHEMA_DIR),$(KUBECONFORM_SCHEMA_DIR)/persistentvolumeclaim-v1.json)" deploy/verify-storage.sh

integration:
	python3 -IB tools/check.py --integration

delivery:
	tools/delivery.sh

.PHONY: admission reconcile watch
admission:
	python3 -IB deploy/reconcile.py
reconcile:
	python3 -IB deploy/reconcile.py --apply
watch:
	python3 -IB deploy/reconcile.py --apply --watch

.PHONY: deploy-library
deploy-library:
	python3 -IB deploy/reconcile.py --promote --apply

.PHONY: portable
portable:
	python3 -IB tools/bundle.py

.PHONY: macos
macos:
	sh packaging/macos/native.sh

.PHONY: native
native:
	mkdir -p .local
	rustc --edition=2021 -C opt-level=3 -C panic=abort -C strip=symbols src/main.rs -o .local/mpx-native

.PHONY: candidate
candidate:
	@test -n "$(ALPHA_NUMBER)" && test -n "$(MPX_HEAD)" || { echo 'Set ALPHA_NUMBER and MPX_HEAD'; exit 1; }
	$(MAKE) delivery
	python3 -IB tools/distribute.py "$(MPX_HEAD)" --number "$(ALPHA_NUMBER)"
