/// L4 表现层：可配置主题色色表。
library;

import 'package:flutter/material.dart';

import '../prefs/ui_prefs.dart';

class AccentChoice {
  const AccentChoice({
    required this.id,
    required this.color,
    this.isDefault = false,
  });

  final String id;
  final Color color;
  final bool isDefault;

  String get name => UiPrefs.accentLabel(id);
}

const List<AccentChoice> accentChoices = <AccentChoice>[
  AccentChoice(id: 'default', color: Color(0xFF229AF0), isDefault: true),
  AccentChoice(id: 'violet', color: Color(0xFF8774E1)),
  AccentChoice(id: 'blue', color: Color(0xFF3390EC)),
  AccentChoice(id: 'cyan', color: Color(0xFF1CA9C9)),
  AccentChoice(id: 'green', color: Color(0xFF4CAF50)),
  AccentChoice(id: 'orange', color: Color(0xFFFF9800)),
  AccentChoice(id: 'pink', color: Color(0xFFE91E63)),
  AccentChoice(id: 'red', color: Color(0xFFE53935)),
  AccentChoice(id: 'gray', color: Color(0xFF9E9E9E)),
];

Color? accentColorOrNull(String id) {
  final c = accentChoiceOf(id);
  return c.isDefault ? null : c.color;
}

AccentChoice accentChoiceOf(String id) => accentChoices.firstWhere(
  (c) => c.id == id,
  orElse: () => accentChoices.first,
);
