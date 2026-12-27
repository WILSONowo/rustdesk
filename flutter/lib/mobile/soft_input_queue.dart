import 'dart:collection';
import 'dart:convert';

/// Capture modifiers when the event arrives, before subsequent key releases.
class AndroidKey {
  final Map<String, List<Object>> _data;
  final bool release;

  AndroidKey.legacy(String name, bool down, bool press,
      {required bool alt,
      required bool ctrl,
      required bool shift,
      required bool command})
      : _data = {
          'legacy': [name, down && !press, press, alt, ctrl, shift, command]
        },
        release = !down && !press;

  AndroidKey.hid(String text, int code, int locks, bool down)
      : _data = {
          'hid': [text, code, locks, down]
        },
        release = !down;

  Map<String, List<Object>> toJson() => _data;
}

typedef _Edit = Future<void> Function();

/// Native keyboard calls can run on different workers. Send the first event
/// immediately. Coalesce only adjacent keys that arrived during a bridge call.
class SoftInputQueue {
  final Future<void> Function(String batch) _dispatch;
  final _pending = Queue<({_Edit? edit, AndroidKey? key})>();
  bool _running = false;
  bool _closed = false;

  SoftInputQueue(this._dispatch);

  void close() {
    _closed = true;
    _pending.clear();
  }

  Future<void> send(Future<void> Function() edit) => _enqueue(edit: edit);

  Future<void> sendKey(AndroidKey key) => _enqueue(key: key);

  Future<void> _enqueue({_Edit? edit, AndroidKey? key}) async {
    if (_closed) return;
    // Reject new presses first. Keep space to release already pressed keys.
    if (_pending.length >= (key?.release == true ? 256 : 128)) {
      throw StateError('Keyboard backlog exceeded');
    }
    _pending.addLast((edit: edit, key: key));
    if (_running) return;
    _running = true;
    try {
      while (_pending.isNotEmpty) {
        final first = _pending.removeFirst();
        if (first.edit != null) {
          await first.edit!();
          continue;
        }
        final batch = [first.key!];
        while (batch.length < 16 &&
            _pending.isNotEmpty &&
            _pending.first.key != null) {
          batch.add(_pending.removeFirst().key!);
        }
        await _dispatch(jsonEncode(batch));
      }
    } finally {
      // Avoid completing partial commands after a bridge failure.
      _pending.clear();
      _running = false;
    }
  }
}
