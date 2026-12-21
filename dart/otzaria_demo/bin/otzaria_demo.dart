// The Otzaria demo and test project: a thin runner over the otzaria package's
// app API (OtzariaLibrary) and its commands. See runOtzariaCli for the usage.
import 'dart:io';

import 'package:otzaria/otzaria.dart';

Future<void> main(List<String> args) async => exitCode = await runOtzariaCli(args);
