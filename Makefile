.PHONY: check ci integration chart delivery

check:
	python3 -IB tools/check.py

ci:
	python3 -IB tools/check.py --ci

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

# Run only from the locally trusted reviewed topic, after main has merged it.
.PHONY: merge-candidate update-server update-mac
merge-candidate:
	python3 -IB tools/updates.py package --tag "$$MPX_TAG" --revision "$$MPX_HEAD" --merge "$$MPX_MERGE"
update-server:
	python3 -IB tools/updates.py server --tag "$$MPX_TAG" --revision "$$MPX_HEAD" --merge "$$MPX_MERGE" --previous "$$MPX_PREVIOUS"
update-mac:
	python3 -IB tools/updates.py mac --tag "$$MPX_TAG" --revision "$$MPX_HEAD" --merge "$$MPX_MERGE" --prefix "$$MPX_MAC_PREFIX"

.PHONY: publish-preview
publish-preview:
	python3 -IB tools/updates.py publish --tag "$$MPX_TAG" --revision "$$MPX_HEAD" --merge "$$MPX_MERGE"
