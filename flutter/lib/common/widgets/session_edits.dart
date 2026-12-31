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

// Only an active negotiation may issue a ticket. The measured chroma can
// temporarily be 4:2:0 while adaptive color is enabled.
class ColorChoice {
  final String _ticket;
  final bool checked;
  bool get available => _ticket.isNotEmpty;
  const ColorChoice._(this._ticket, this.checked);

  static ColorChoice read(String? state) {
    final parts = state?.split(':');
    if (parts == null || parts.length != 2 ||
        (int.tryParse(parts.first) ?? 0) <= 0 ||
        !const ['0', '1'].contains(parts.last)) {
      return const ColorChoice._('', false);
    }
    return ColorChoice._(parts.first, parts.last == '1');
  }

  String request(bool value) => '$_ticket:${value ? 1 : 0}';
}

// A checked preference is a request. Only the negotiated chroma proves 4:4:4.
bool supportsTrueColor(String? format, {bool rext = false, bool avc = false}) =>
    const ['AV1', 'VP9'].contains(format?.toUpperCase()) ||
    (avc && format?.toUpperCase() == 'H264') ||
    (rext && format?.toUpperCase() == 'H265');
