typedef struct {
  float a;
  float b;
} F2;
typedef struct {
  long a, b, c;
} Big;

int add(int a, int b) { return a + b; }
double twice(double x) { return x * 2.0; }
int sum10(int a0, int a1, int a2, int a3, int a4, int a5, int a6, int a7,
          int a8, int a9) {
  return a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9;
}
F2 swap_f2(F2 p) {
  F2 r = {p.b, p.a};
  return r;
}
Big add_big(Big x, long k) {
  Big r = {x.a + k, x.b + k, x.c + k};
  return r;
}
