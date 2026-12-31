"""External refusal at the live handoff. This program never contacts a vendor."""
from datetime import datetime, timezone
import json
import time


def refusal(epoch):
    reset = datetime.fromtimestamp(epoch+1200, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    return {"type":"turn.failed", "error":{"message":
            f"429 Subscription quota exhausted. Your usage window resets at {reset}."}}


if __name__ == "__main__":
    print(json.dumps(refusal(int(time.time())+1)))
    raise SystemExit(1)
