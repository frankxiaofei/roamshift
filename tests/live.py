"""Run real commands only. Requires a Unix Docker socket and a local Linux image."""
import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "examples"))
from placement import log, measure
from scheduled import exercise

parser = argparse.ArgumentParser()
parser.add_argument("--context", required=True)
parser.add_argument("--image", default="alpine:3.20")
parser.add_argument("--hermes", action="store_true")
args = parser.parse_args()
args.remote = False
args.delay = 15
measure(args.context, args.image)
counts = exercise(args)
if args.hermes:
    from hermes_report import report
    report(*counts)
log("passed", hermes=args.hermes)
