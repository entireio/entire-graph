'require_relative 'animal'' resolves to external:import:animal although
animal.rb exists in the fixture, and Dog < Animal produces no EXTENDS edge.
Expect IMPORTS file:dog.rb -> file:animal.rb and EXTENDS Dog -> Animal.
