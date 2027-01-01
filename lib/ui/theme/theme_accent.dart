/// L4 表现层：Telegram 风格精选强调色与双色气泡渐变色表。
library;

import 'package:flutter/material.dart';

import '../prefs/ui_prefs.dart';

class AccentChoice {
  const AccentChoice({
    required this.id,
    required this.color,
    required this.secondary,
    this.isDefault = false,
  });

  final String id;
  final Color color;
  final Color secondary;
  final bool isDefault;

  String get name => UiPrefs.accentLabel(id);
}

const List<AccentChoice> accentChoices = <AccentChoice>[
  AccentChoice(
    id: 'default',
    color: Color(0xFF229AF0),
    secondary: Color(0xFF1A6DD1),
    isDefault: true,
  ),
  AccentChoice(
    id: 'blue',
    color: Color(0xFF3390EC),
    secondary: Color(0xFF1C65C8),
  ),
  AccentChoice(
    id: 'indigo',
    color: Color(0xFF5B6CF0),
    secondary: Color(0xFF3E4CC7),
  ),
  AccentChoice(
    id: 'violet',
    color: Color(0xFF8774E1),
    secondary: Color(0xFF6348C9),
  ),
  AccentChoice(
    id: 'orchid',
    color: Color(0xFFC25AE6),
    secondary: Color(0xFF8E3EC7),
  ),
  AccentChoice(
    id: 'pink',
    color: Color(0xFFE94E89),
    secondary: Color(0xFFC43B7B),
  ),
  AccentChoice(
    id: 'red',
    color: Color(0xFFE5534B),
    secondary: Color(0xFFC23934),
  ),
  AccentChoice(
    id: 'orange',
    color: Color(0xFFF2853F),
    secondary: Color(0xFFD65E2B),
  ),
  AccentChoice(
    id: 'amber',
    color: Color(0xFFE5A429),
    secondary: Color(0xFFC98218),
  ),
  AccentChoice(
    id: 'green',
    color: Color(0xFF34B374),
    secondary: Color(0xFF218C5B),
  ),
  AccentChoice(
    id: 'cyan',
    color: Color(0xFF1CA9C9),
    secondary: Color(0xFF1B77B8),
  ),
  AccentChoice(
    id: 'gray',
    color: Color(0xFF7D8C9C),
    secondary: Color(0xFF5B6978),
  ),
];

Color? accentColorOrNull(String id) {
  final c = accentChoiceOf(id);
  return c.isDefault ? null : c.color;
}

Color? accentSecondaryOrNull(String id) {
  final c = accentChoiceOf(id);
  return c.isDefault ? null : c.secondary;
}

AccentChoice accentChoiceOf(String id) => accentChoices.firstWhere(
  (c) => c.id == id,
  orElse: () => accentChoices.first,
);
