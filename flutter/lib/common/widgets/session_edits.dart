// Serialize edits per session. A rejected edit must not block the next choice.
class SessionEdits {
  static final _tails = Expando<Future<void>>();
  static Future<void> settle(Object owner) => _tails[owner] ?? Future.value();

  static Future<void> run(Object owner, Future<void> Function() edit) {
    final next = settle(owner).then((_) => edit());
    _tails[owner] = next.catchError((Object _) {});
    return next;
  }
}

class SliderDraft {
  double? _value;
  void change(double value) => _value = value;
  double? take() {
    final value = _value;
    _value = null;
    return value;
  }
}

// A checked preference is a request. Only the negotiated chroma proves 4:4:4.
bool supportsTrueColor(String? format, {bool rext = false, bool avc = false}) =>
    const ['AV1', 'VP9'].contains(format?.toUpperCase()) ||
    (avc && format?.toUpperCase() == 'H264') ||
    (rext && format?.toUpperCase() == 'H265');
