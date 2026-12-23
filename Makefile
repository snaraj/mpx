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
