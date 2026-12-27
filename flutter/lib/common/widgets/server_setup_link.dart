import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../common.dart';

/// Only a deliberate click opens the setup guide. No account or device data is sent.
class ServerSetupLink extends StatelessWidget {
  const ServerSetupLink({super.key});

  static const homepage = 'https://remote.neko-arc.top/';

  @override
  Widget build(BuildContext context) {
    return Semantics(
      link: true,
      child: InkWell(
        onTap: () async {
          try {
            if (await launchUrl(Uri.parse(homepage),
                mode: LaunchMode.externalApplication)) {
              return;
            }
          } catch (_) {
            // A minimal Linux desktop may have no registered web browser.
          }
          if (context.mounted) {
            ScaffoldMessenger.maybeOf(context)?.showSnackBar(
              const SnackBar(content: SelectableText(homepage)),
            );
          }
        },
        child: Text(
          translate('Configure a relay server'),
          style: const TextStyle(decoration: TextDecoration.underline),
        ),
      ),
    );
  }
}
