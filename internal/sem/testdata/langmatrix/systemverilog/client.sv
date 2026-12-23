`include "protocol.svh"
interface bus;
  import protocol::*;
  task drive(input int n);
    send(encode(n));
  endtask
endinterface

class Client extends protocol::Base;
  function int value(input int n);
    return protocol::encode(n);
  endfunction
endclass

module demo;
  bus link();
  initial link.drive(1);
endmodule
