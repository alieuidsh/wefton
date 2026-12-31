"""Adapt the drill rig's rehearsal vendor to the new tasks. Drill only."""
import json
from common import ROOT, HERE, BUS, checked, read, save


def vendor():
    source = read(ROOT/"crates/wefton/tests/it/linux_prod_path/rehearsal_vendor.py")
    start = source.index("def worker(")
    end = source.index("def dispatcher(")
    # The drill deliberately makes plausible mistakes. It does not know the judge.
    source = source.replace("            text = answer(conversation, turn)",
                            read(HERE/"refusal.txt") + "            text = answer(conversation, turn)")
    source = source.replace('def reviewer(conversation="", turn=""):',
                            'def reviewer(conversation="", turn=""):\n'
                            '    if draft():\n'
                            '        return "VERDICT FAIL: compatible bookings can be combined.\\n'
                            'Finding: reserve.py:4 | must | combine compatible bookings\\n  CHECK schedule: exit 1"')
    return source[:start] + read(HERE/"seat.txt") + "\n" + source[end:]


def plain_vendor(path):
    v = vendor().replace(" or not on_seat_branch():", ":").split('if sys.argv[1:2] == ["usage"]:')[0]
    frames = read(ROOT/"crates/transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl")
    frames = [json.loads(line) for line in frames.splitlines() if line.startswith("{")]
    v = v.replace("VERSION_LINE", '"drill"').replace("MUSE_FRAMES", repr(frames))
    v = v.replace("text = answer(turn, turn)", "text = reviewer(turn, turn)")
    save(path, v + """
if "--prompt-file" in sys.argv:
    muse()
else:
    turn = sys.stdin.read(65536)
    reset = reject(turn)
    if reset:
        send({"type":"turn.failed","error":{"message":quotahold_f11_line(reset)}})
        sys.exit(1)
    reply = worker(turn, "plain")
    send({"type":"item.completed","item":{"type":"agent_message","text":reply}})
    send({"type":"turn.completed","usage":{"input_tokens":101,"output_tokens":17}})
""")
    path.chmod(0o700)


def setup(base, wefton):
    save(base/"vendor.py", vendor())
    env = dict(BUS, WEFTON_BIN=str(wefton), RIG_VENDOR_FILE=str(base/"vendor.py"),
               WEFTON_TEST_FETCH_TABLE="loopback-only", HOME=str(base/"home"))
    checked(["bash", HERE/"rig.sh", base], env=env, seconds=90)
