class Bean {}

class Other {}

class Braced {
  Map<String, Bean> byName = {};
}

class Callback {
  void Function(Bean) cb = (b) {};
}

// A method parameter is no field, so Plain holds no Other.
class Plain {
  int count = 0;
  void run(Other o) {}
}
