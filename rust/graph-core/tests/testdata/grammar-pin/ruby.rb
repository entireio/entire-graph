# Valid Ruby constructs that the pinned grammar must keep.
# pin: class Invoice
# pin: function helper
# pin: method Invoice.build
# pin: method Invoice.initialize
# pin: method Invoice.paid?
# pin: method Invoice.tax
# pin: module Billing
module Billing
  class Invoice < Base
    attr_reader :total

    def initialize(total)
      @total = total
    end

    def self.build(**opts)
      new(opts.fetch(:total, 0))
    end

    def paid? = total.zero?

    private

    def tax
      total * 0.2
    end
  end
end

def helper(*args, &block)
  block&.call(*args)
end
