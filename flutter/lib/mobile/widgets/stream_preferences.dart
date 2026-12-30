import 'package:flutter/material.dart';

String rateGroup(int fps) =>
    const [0, 30, 60, 90, 120, 144].contains(fps) ? '$fps' : 'custom';

// Store outside the overlay builder. Drain any in-flight write before reopening.
class StreamPreference<T> extends ValueNotifier<T> {
  final Future<void> Function(T) write;
  final Future<T> Function() read;
  final Object owner;
  static final _pending = Expando<Future<void>>();
  static Future<void> settle(Object owner) =>
      _pending[owner] ?? Future<void>.value();
  int _revision = 0;
  bool _editing = false;
  T _saved;

  StreamPreference(this.owner, T initial, this.write, this.read)
      : _saved = initial,
        super(initial);

  Future<void> select(T next) {
    value = next;
    final revision = ++_revision;
    final done = settle(owner).then((_) async {
      if (revision != _revision) return;
      try {
        await write(next);
        _saved = await read();
      } catch (_) {
        try {
          _saved = await read();
        } catch (_) {}
      }
      if (revision == _revision) value = _saved;
    });
    _pending[owner] = done;
    return done;
  }

  Future<void> edit(Future<T?> Function(T) open) async {
    if (_editing) return;
    _editing = true;
    try {
      final next = await open(value);
      if (next != null) await select(next);
    } finally {
      _editing = false;
    }
  }
}

class StreamChoice<T> extends StatelessWidget {
  final StreamPreference<T> preference;
  final String option;
  final Widget title;
  final String Function(T) group;
  final VoidCallback? onTap;
  const StreamChoice(
      {super.key,
      required this.preference,
      required this.option,
      required this.title,
      required this.group,
      required this.onTap});

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<T>(
        valueListenable: preference,
        builder: (context, value, _) => RadioListTile<String>(
          visualDensity: VisualDensity.compact,
          controlAffinity: ListTileControlAffinity.trailing,
          title: title,
          value: option,
          groupValue: group(value),
          toggleable: option == 'custom',
          onChanged: onTap == null ? null : (_) => onTap!(),
        ),
      );
}
