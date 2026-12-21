#include <test.h>
int main(void) {
    int (*p)(void) = box64dl_init;
    if (p == 0){
        eprintf("error: can not find box64dl_init!\n");
        return -1;
    }
    else{
        return 0;
    }
}
