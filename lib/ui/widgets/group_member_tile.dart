import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import 'telegram_avatar.dart';

class GroupMemberTile extends StatelessWidget {
  const GroupMemberTile({
    super.key,
    required this.contact,
    required this.checked,
    required this.onChanged,
    this.showAvatar = false,
    this.showTrust = false,
  });

  final EchoContact contact;
  final bool checked;
  final ValueChanged<bool?> onChanged;
  final bool showAvatar;
  final bool showTrust;

  @override
  Widget build(BuildContext context) => CheckboxListTile(
    dense: true,
    contentPadding: EdgeInsets.zero,
    value: checked,
    secondary: showAvatar
        ? TelegramAvatar(
            name: contact.name,
            size: 32,
            imagePath: contact.avatarPath,
          )
        : null,
    title: Text(
      contact.name,
      maxLines: 1,
      overflow: showTrust ? TextOverflow.ellipsis : null,
    ),
    subtitle: Text(
      [
        if (showTrust) contact.trustLabel,
        if (contact.hasNostr) '⚡Nostr',
        if (contact.hasEmail) '✉️${contact.email}',
      ].join(' · '),
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: const TextStyle(fontSize: 11.5),
    ),
    onChanged: onChanged,
  );
}
