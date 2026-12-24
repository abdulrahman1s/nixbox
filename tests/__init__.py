import atexit
import os
import tempfile

# Tests must never touch the user's own saved answers and history.
_state = tempfile.TemporaryDirectory()
atexit.register(_state.cleanup)
os.environ["XDG_STATE_HOME"] = _state.name
# Read when app_updates is first imported.
os.environ["APP_UPDATES_CONFIG"] = os.path.join(os.path.dirname(__file__), "config.json")
