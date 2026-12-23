package protocol;
  class Base; endclass

  function automatic int encode(input int n);
    return n + 1;
  endfunction

  task automatic send(input int n);
    $display("%d", n);
  endtask
endpackage
