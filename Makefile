.PHONY: check ci integration chart delivery

check:
	python3 -IB tools/check.py

ci: check chart integration

chart:
	deploy/verify.sh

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
